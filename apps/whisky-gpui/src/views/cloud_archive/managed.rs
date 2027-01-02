//! Only stage verified cloud inputs. A library entry is not changed until the
//! existing EXE-choice and registration transaction succeeds.
use super::*;
use archive_install::managed::{self,ManagedIssue,SessionSecret};
use std::collections::BTreeMap;
#[derive(Default)]
pub(super) struct Passwords {
    generation: Uuid,
    owner: Option<extraction::Scope>,
    pub(super) waiting: Option<(extraction::Scope,usize,String)>,
    pub(super) field: Option<Entity<InputState>>,
    known: BTreeMap<usize,SessionSecret>,
    pub(super) picker: password_picker::Picker,
}
impl Passwords {
    pub(super) fn forget(&mut self) {
        self.known.clear();
        self.picker = Default::default();
        self.field=None;
        self.generation=Uuid::new_v4();
    }
}
fn decoder()->io::Result<PathBuf>{
    // Only locate an adjacent bundle component. Never run an environment or
    // PATH-supplied program with an archive password.
    let exe=std::env::current_exe()?.canonicalize()?;
    let bin=exe.parent().ok_or(io::ErrorKind::NotFound)?;
    #[cfg(target_os="macos")]
    let dir=bin.parent().ok_or(io::ErrorKind::NotFound)?.join("Helpers");
    #[cfg(not(target_os="macos"))]
    let dir=bin.to_owned();
    if dir.exists() && dir.canonicalize()?!=dir {return Err(io::ErrorKind::InvalidInput.into());}
    Ok(dir.join("7zz"))
}
pub(super) fn io_notice(e: &io::Error, fallback: Notice) -> Notice {
    if archive::is_incomplete_volumes(e) {
        Notice::IncompleteVolumes
    } else if let Some(n) = StorageNotice::from_error(e, SpaceTarget::Library) {
        Notice::Space(n)
    } else {
        match e.kind() {
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => Notice::ManagedAccess,
            io::ErrorKind::Interrupted => Notice::ManagedCancelled,
            _ => fallback,
        }
    }
}

impl WhiskyApp {
    pub(super) fn forget_archive_secrets(&mut self) {
        if let Some(v)=self.cloud_archive_view.as_mut(){v.passwords.forget();}
    }
    pub(super) fn archive_password_field(&mut self,window:&mut Window,cx:&mut Context<Self>)->Option<Entity<InputState>>{
        let v=self.cloud_archive_view.as_mut()?;
        let (scope,_,_)=v.passwords.waiting.as_ref()?;
        if Some(scope)!=extraction::Scope::current(v).as_ref(){v.passwords=Passwords::default();return None;}
        v.passwords.picker.search.get_or_insert_with(|| {
            let search = cx.new(|cx| InputState::new(window, cx).placeholder(s().cloud_archive.vault_label_search));
            cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) { cx.notify(); }
            }).detach();
            search
        });
        Some(v.passwords.field.get_or_insert_with(||super::password_input::new_field(window,cx)).clone())
    }
    pub(super) fn accept_archive_password(&mut self,password:String,cx:&mut Context<Self>){
        let Some(v)=self.cloud_archive_view.as_mut().filter(|v|!v.busy())else{return};
        let Some((scope,group,name))=v.passwords.waiting.as_ref()else{return;};
        if Some(scope)!=extraction::Scope::current(v).as_ref()||!extraction::Scope::still_bound(v){
            v.passwords=Passwords::default();v.result=Some(Notice::SourceChanged);cx.notify();return;
        }
        let Ok(secret)=SessionSecret::new(password)else{v.result=Some(Notice::PasswordRetry);cx.notify();return;};
        v.passwords.picker.submit(*group, name);
        v.passwords.known.insert(*group,secret);
        v.passwords.waiting=None;
        v.passwords.field=None;
        self.prepare_archive(None,cx);
    }
    pub(super) fn prepare_managed(&mut self,index:usize,cx:&mut Context<Self>){
        let budgets=self.download_registry.managed_disk_budget();
        let Some(v)=self.cloud_archive_view.as_mut().filter(|v|!v.busy()&&v.prepared.is_none()&&!v.installed()&&v.batch_group()==Some(index))else{return};
        let Some(scope)=extraction::Scope::current(v).filter(|_|extraction::Scope::still_bound(v))else{v.result=Some(Notice::SourceChanged);cx.notify();return;};
        let setup = (|| {
            let root = v.install_root.as_ref().ok_or(Notice::ManagedLocation)?;
            let approval = v.install_approval(root).map_err(|e| io_notice(&e, Notice::ManagedLocation))?;
            let groups = v.batch.as_ref().ok_or(Notice::ManagedCache)?
                .managed_inputs(index).map_err(|e| io_notice(&e, Notice::ManagedCache))?;
            let data = data_root().map_err(|e| io_notice(&e, Notice::ManagedCache))?;
            let tool = decoder().map_err(|e| io_notice(&e, Notice::ManagedInvalid))?;
            Ok((data, tool, approval, groups))
        })();
        let (data, tool, approved, groups) = match setup {
            Ok(value) => value,
            Err(notice) => {
                v.result = Some(notice);
                cx.notify();
                return;
            }
        };
        if v.passwords.owner.as_ref()!=Some(&scope){v.passwords=Passwords::default();v.passwords.owner=Some(scope.clone());}
        let names:Vec<String>=groups.iter().map(|g|g.entry.clone()).collect();
        let secrets=std::mem::take(&mut v.passwords.known);
        v.passwords.waiting=None;
        v.passwords.field=None;
        let generation=v.passwords.generation;
        v.result=None;
        v.activity=Some(ArchiveActivity::PreparingManaged);
        v.managed_preparation=true;
        self.archive_prepare_job(cx,move|cancel|{
            approved.check()?;
            let result=managed::prepare_groups_with_passwords_at_with_budget(groups,&data,&approved.library,approved.library_node,&tool,&secrets,&cancel,||budgets.staging());
            approved.check()?;
            Ok((result,approved,secrets))
        },move|this,result,cx|{
            let Some(v)=this.cloud_archive_view.as_mut()else{return};
            if extraction::Scope::current(v).as_ref()!=Some(&scope)||!extraction::Scope::still_bound(v){
                v.result=Some(Notice::SourceChanged);return;
            }
            let (result,approved,mut secrets)=match result {
                Ok(value) => value,
                Err(e) => {v.result=Some(io_notice(&e, Notice::ManagedLocation));return;}
            };
            v.result=Some(match result{
                Ok(stage)=>{
                    if generation == v.passwords.generation {
                        password_picker::save_verified(v, secrets, cx);
                    }
                    v.prepared=Some(stage);v.prepared_approval=Some(approved);v.prepared_output=None;Notice::BeforeInstall},
                Err((Some(i),e @ (ManagedIssue::PasswordRequired|ManagedIssue::PasswordOrDamaged))) if i<names.len()=>{
                    secrets.remove(&i);
                    v.passwords.picker.discard_rejected(i);
                    if generation==v.passwords.generation {v.passwords.known=secrets;}
                    v.passwords.waiting=Some((scope,i,names[i].clone()));
                    if matches!(e,ManagedIssue::PasswordOrDamaged){Notice::PasswordRetry}else{Notice::PasswordRequired}
                }
                Err((_,ManagedIssue::Unsupported))=>Notice::OpenOutside,
                Err((_,ManagedIssue::Cancelled))=>Notice::ManagedCancelled,
                Err((_,ManagedIssue::MissingVolume))=>Notice::IncompleteVolumes,
                Err((_,ManagedIssue::InputChanged))=>Notice::ManagedCache,
                Err((_,ManagedIssue::InvalidManifest))=>Notice::ManagedManifest,
                Err((_,ManagedIssue::DecodeFailed))=>Notice::ManagedDecode,
                Err((_,ManagedIssue::NoEntrypoint))=>Notice::ManagedNoExe,
                Err((_, ManagedIssue::WorkspaceSpace(e))) => StorageNotice::from_error(&e, SpaceTarget::Cache).map(Notice::Space).unwrap_or(Notice::ManagedCache),
                Err((_,ManagedIssue::Other(e)))=>io_notice(&e, Notice::ManagedInvalid),
                Err(_)=>Notice::ManagedInvalid,
            });
            cx.notify();
        });
    }
}

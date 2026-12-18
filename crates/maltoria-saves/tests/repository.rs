use maltoria_saves::*;
use std::{fs,io,path::Path};
fn setup()->(tempfile::TempDir,Repository,GameIdentity,Source){
 let t=tempfile::tempdir().unwrap();let repo=Repository::open(t.path().join("store")).unwrap();
 let g=GameIdentity{install_id:new_id(),set_id:new_id(),title:"灯".into(),backend:"wine".into(),..Default::default()};
 let s=Source{location:Location{id:new_id(),root:"game".into(),relative:"saves".into(),label:"saves".into()},physical:t.path().join("saves")};
 fs::create_dir(&s.physical).unwrap();(t,repo,g,s)
}
#[test]fn abc_full_manifests_are_independent(){
 let(t,r,g,s)=setup();let path=&s.physical;
 let bytes=vec![42;2<<20];fs::write(path.join("slot.bin"),&bytes).unwrap();fs::write(path.join("duplicate"),&bytes).unwrap();
 fs::write(path.join("消す"),b"delete me").unwrap();fs::create_dir(path.join("空")).unwrap();fs::write(path.join("empty"),b"").unwrap();
 let take=||r.lock().unwrap().capture(&g,std::slice::from_ref(&s),Trigger::Manual,false,|_|Ok(())).unwrap();
 let a=take();assert_eq!(a.new_bytes,(2<<20)+9);assert_eq!(a.new_objects,3);
 fs::write(path.join("slot.bin"),vec![41;2<<20]).unwrap();let b=take();assert_eq!(b.new_bytes,2<<20);assert_eq!(b.new_objects,1);
 fs::rename(path.join("slot.bin"),path.join("移動")).unwrap();fs::remove_file(path.join("消す")).unwrap();let c=take();assert_eq!(c.new_bytes,0);assert_eq!(c.new_objects,0);
 assert!(!take().created);
 fs::remove_file(r.root().join("snapshots").join(format!("{}.json",b.snapshot.id))).unwrap();
 for(o,filename,amount) in [(a,"slot.bin",42u8),(c,"移動",41u8)]{
   let v=t.path().join(&o.snapshot.id);r.materialize(&o.snapshot,&v).unwrap();
   let root=v.join(&s.location.id);assert_eq!(fs::read(root.join(filename)).unwrap(),vec![amount;2<<20]);
   assert!(root.join("空").is_dir());assert_eq!(fs::read(root.join("empty")).unwrap(),b"");
   assert!(r.materialize(&o.snapshot,&v).is_err());assert!(!v.join("repo").exists());
 }
 assert!(r.audit().unwrap().is_empty())
}
#[test]fn cancellation_lock_mutation_and_empty_are_fail_closed(){
 let(t,r,g,s)=setup();let path=&s.physical;fs::write(path.join("slot"),b"original").unwrap();
 let locked=r.lock().unwrap();assert!(r.lock().is_err());
 let first=locked.capture(&g,std::slice::from_ref(&s),Trigger::Manual,false,|_|Ok(())).unwrap();
 fs::write(path.join("slot"),b"modified").unwrap();
 assert!(locked.capture(&g,std::slice::from_ref(&s),Trigger::Manual,false,|p|if p.stage==Stage::Write{Err(io::Error::other("ENOSPC"))}else{Ok(())}).is_err());
 let mut changed=false;assert!(locked.capture(&g,std::slice::from_ref(&s),Trigger::Manual,false,|p|{
   if !changed && p.stage==Stage::Verify{fs::write(path.join("slot"),b"another!")?;changed=true}Ok(())
 }).is_err());
 assert_eq!(r.list_snapshots().unwrap().len(),1);fs::remove_file(path.join("slot")).unwrap();
 assert!(locked.capture(&g,std::slice::from_ref(&s),Trigger::Exit,false,|_|Ok(())).is_err());
 assert!(locked.capture(&g,std::slice::from_ref(&s),Trigger::Manual,true,|_|Ok(())).is_ok());
 let h=first.snapshot.entries.iter().find_map(|e|e.object.clone()).unwrap();fs::write(r.object_path(&h).unwrap(),b"corrupt!").unwrap();
 assert_eq!(r.audit().unwrap()[&h], vec![first.snapshot.id.clone()]);drop(locked);
 assert!(r.materialize(&first.snapshot,&t.path().join("no-partial")).is_err());assert!(!t.path().join("no-partial").exists())
}
fn cp(a:&Path,b:&Path){fs::create_dir(b).unwrap();for e in fs::read_dir(a).unwrap(){let e=e.unwrap();if e.file_type().unwrap().is_dir(){cp(&e.path(),&b.join(e.file_name()))}else{fs::copy(e.path(),b.join(e.file_name())).unwrap();}}}
#[test]fn migrate_fixed_m0_read_only_damaged_and_rerun(){
 let t=tempfile::tempdir().unwrap();let base=t.path().join("v0");cp(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/m0").as_path(),&base);
 let r=Repository::open(t.path().join("v1")).unwrap();let out=legacy::migrate_all(&r,&base).unwrap();
 assert_eq!(out.damaged.len(),1,"{:?}",out);assert_eq!(out.imported.len(),3,"{:?}",out);
 let out=legacy::migrate_all(&r,&base).unwrap();assert!(out.imported.is_empty());assert_eq!(out.existing.len(),3);
 let expected:serde_json::Value=serde_json::from_slice(&fs::read(base.join("expectations.json")).unwrap()).unwrap();
 for row in expected.as_array().unwrap(){let name=row["snapshot"].as_str().unwrap();let id=name.splitn(3,'-').nth(2).unwrap();
 let s=r.read_snapshot(id).unwrap();let dir=t.path().join(id);r.materialize(&s,&dir).unwrap();let old=base.join(row["repo"].as_str().unwrap()).join(name);assert!(old.join("manifest.json").is_file());
 for (k,v) in row["bytes_hex"].as_object().unwrap(){let (label,path)=k.split_once('/').unwrap();let i:usize=label.split('-').next().unwrap().parse().unwrap();
 let b=fs::read(dir.join(&s.locations[i-1].id).join(path)).unwrap();let hex=b.iter().map(|p|format!("{p:02x}")).collect::<String>();assert_eq!(hex,v.as_str().unwrap());assert_eq!(b,fs::read(old.join(k)).unwrap());}}
}


#[test]fn future_dated_import_does_not_hide_new_current_snapshot(){
    let(_t,r,g,s)=setup();fs::write(s.physical.join("slot"),b"one").unwrap();
    let lock=r.lock().unwrap();let first=lock.capture_at(&g,std::slice::from_ref(&s),Trigger::Manual,false,Some((new_id(),now_ms()+30000)),|_|Ok(())).unwrap();
    fs::write(s.physical.join("slot"),b"two").unwrap();
    let next=lock.capture(&g,std::slice::from_ref(&s),Trigger::Manual,false,|_|Ok(())).unwrap();assert!(next.snapshot.created_ms>first.snapshot.created_ms);
    assert!(!lock.capture(&g,&[s],Trigger::Exit,false,|_|Ok(())).unwrap().created);
}
#[test]fn rebuild_damaged_index_and_name_corrupt_refs(){
    let(_t,r,g,s)=setup();fs::write(s.physical.join("file"),b"test data").unwrap();
    let o=r.lock().unwrap().capture(&g,&[s],Trigger::Manual,false,|_|Ok(())).unwrap();
    fs::write(r.root().join("index-v1.json"),b"broken").unwrap();
    assert!(r.rebuild_index().unwrap().healthy());
    let h=o.snapshot.entries.iter().find_map(|x|x.object.as_ref()).unwrap();fs::remove_file(r.object_path(h).unwrap()).unwrap();
    let bad=new_id();fs::write(r.root().join("snapshots").join(format!("{bad}.json")),b"{").unwrap();
    let index=r.rebuild_index().unwrap();assert_eq!(index.damaged_objects[h],vec![o.snapshot.id]);assert!(index.damaged_manifests.contains_key(&format!("{bad}.json")));
}

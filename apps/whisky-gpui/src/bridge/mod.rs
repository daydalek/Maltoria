//! Live connection to the Swift `whisky-bridge` helper.
//!
//! M1b reads the container catalogue and each bottle's library over the bridge.
//! M2b adds the runtime session: configure on bottle selection, a cursor poll
//! over `runtime.events`, and launch/cancel/stop commands. The supervisor is
//! restartable: a failed or timed-out session can be replaced without
//! restarting the UI process.

pub(crate) mod dto;
pub(crate) mod supervisor;

pub(crate) use supervisor::{
    ArchiveRemovalAck, BottleCreateUpdate, BottleOperation, BottleOperationUpdate, BridgeEvent, BridgeSupervisor,
    DiagnosticKind, DiagnosticUpdate, EntryMutation, FolderEdit, MetadataUpdate, ProgramMutation,
    ScanUpdate, SetupUpdate, diagnose_launch, print_config, print_folders, print_library,
    print_processes, print_programs, print_runtime, print_status, print_winetricks, watch_runtime,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BridgeStatus {
    Locating,
    Starting,
    Connected {
        helper: String,
        version: String,
        methods: usize,
    },
    Failed {
        reason: String,
        retryable: bool,
    },
    Stopped,
}

impl BridgeStatus {
    pub(crate) fn label(&self) -> &'static str {
        let d = &crate::i18n::s().dialogs;
        match self {
            Self::Locating | Self::Starting => d.bridge_connecting,
            Self::Connected { .. } => d.bridge_connected,
            Self::Failed { .. } | Self::Stopped => d.bridge_unavailable,
        }
    }
}

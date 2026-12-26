//! One action vocabulary for keyboard and mouse dispatch.
mod bindings;
mod click;
mod compound_check;
mod controller;
mod diagnostics;
mod divider;
mod help;
mod metadata;
mod navigation;
mod notifications;
mod operation_dialog;
mod operation_exit;
mod operation_jobs;
pub(crate) use operation_jobs::{conflict_disabled, conflict_shortcut};
mod operation_mutation;
pub(crate) use operation_mutation::{
    escaped_rename, operation_name_error, remote_directory_rename,
};
mod operation_transfer;
mod operation_trash;
mod operations;
mod path_copy;
mod path_navigation;
mod pattern;
pub(crate) mod policy_menu;
pub use policy_menu::PolicyMenu;
mod profiles;
mod remote;
mod scroll;
mod ssh;
pub(crate) mod view;
pub(crate) use bindings::normalize_chord;
pub use bindings::{Bindings, chord};
pub use controller::Controller;
pub(crate) use help::key_name;
pub use help::{
    ContextHelp, HelpEntry, HelpFragment, HelpHit, HelpParagraph, HelpPicker, HelpSection,
    HelpTarget, HelpTopic, ViewHelpTopic, help_hits,
};

/// Browser and local-operation actions share dispatch; later milestones explain unavailability.
#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    PathCopy,
    Up,
    Down,
    ExtendUp,
    ExtendDown,
    Home,
    End,
    PageUp,
    PageDown,
    Enter,
    Parent,
    Back,
    Forward,
    Quit,
    SaveQuit,
    Help,
    Diagnostics,
    DiagnosticsUp,
    DiagnosticsDown,
    TogglePanes,
    FocusPane,
    Maximise,
    SplitLeft,
    SplitRight,
    ToggleSidebar,
    Metadata,
    Info,
    ViewOptions,
    KeepFilter,
    ViewProfiles,
    HumanSizes,
    FuzzyTimestamps,
    Permissions,
    OwnerDisplay,
    ColumnSize,
    ColumnModified,
    ColumnAttributes,
    ColumnOwner,
    MetadataPresentation,
    Count,
    Cancel,
    Mark,
    MarkNext,
    SelectAll,
    MarkExtension,
    MarkFinalExtension,
    ClearVisible,
    PatternSelection,
    Filter,
    Hidden,
    Ignore,
    Refresh,
    Sort,
    Reverse,
    Group,
    SortMenu,
    GroupMenu,
    HiddenMenu,
    IgnoreMenu,
    Viewer,
    Editor,
    Copy,
    Move,
    Mkdir,
    CreateFile,
    Trash,
    Delete,
    Rename,
    Attributes,
    Jobs,
    Notifications,
    DismissToast,
    DismissToasts,
    CopyQuick,
    MoveQuick,
    Path,
    FullPath,
    Zoxide,
    OppositeZoxide,
    ExitDirectory,
    ConnectSsh,
}

impl Action {
    pub(super) fn repeatable(self) -> bool {
        matches!(
            self,
            Action::Up
                | Action::Down
                | Action::Home
                | Action::End
                | Action::PageUp
                | Action::PageDown
                | Action::ExtendUp
                | Action::ExtendDown
                | Action::Parent
                | Action::Back
                | Action::Forward
                | Action::SplitLeft
                | Action::SplitRight
                | Action::DiagnosticsUp
                | Action::DiagnosticsDown
        )
    }
}

pub(crate) use help::paragraph as help_paragraph;

//! How much a model may do without asking.

use gpui::SharedString;
use oxigen_ui::{IconName, SelectItem};
use serde::{Deserialize, Serialize};

/// What an action can cause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    /// Only looks at files of the project, or creates something new elsewhere.
    Harmless,
    /// Changes files of the project.
    Edit,
    /// Can do anything the person can do.
    Execute,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessMode {
    AskAlways,
    #[default]
    AskForChanges,
    EditFreely,
    Full,
}

impl AccessMode {
    pub const ALL: [AccessMode; 4] = [
        AccessMode::AskAlways,
        AccessMode::AskForChanges,
        AccessMode::EditFreely,
        AccessMode::Full,
    ];

    pub fn allows(self, risk: Risk) -> bool {
        match self {
            AccessMode::AskAlways => false,
            AccessMode::AskForChanges => risk == Risk::Harmless,
            AccessMode::EditFreely => risk != Risk::Execute,
            AccessMode::Full => true,
        }
    }
}

impl SelectItem for AccessMode {
    fn label(&self) -> SharedString {
        match self {
            AccessMode::AskAlways => "Ask every time",
            AccessMode::AskForChanges => "Ask before changes",
            AccessMode::EditFreely => "Edit files freely",
            AccessMode::Full => "Full access",
        }
        .into()
    }

    fn icon(&self) -> Option<IconName> {
        Some(match self {
            AccessMode::AskAlways => IconName::Hand,
            AccessMode::AskForChanges => IconName::Shield,
            AccessMode::EditFreely => IconName::Edit,
            AccessMode::Full => IconName::LockOpen,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_mode_allows_more_than_the_one_before() {
        let allowed = AccessMode::ALL.map(|mode| {
            [Risk::Harmless, Risk::Edit, Risk::Execute]
                .into_iter()
                .filter(|risk| mode.allows(*risk))
                .count()
        });
        assert_eq!(allowed, [0, 1, 2, 3]);
    }
}

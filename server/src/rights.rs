//! Who may do what. `docs/dev/SERVER_SECURITY.md` has the rules.
//!
//! Access tokens, the people who use the web GUI and hosts all have a list of rights, and [`Rights::may`] is
//! the only place that looks at one, besides the query that lets a command out, in `db/commands.rs`.

use anyhow::{Result, bail};
use caravel_protocol::messages::fits;
use serde::{Deserialize, Serialize};

/// All that needs a right.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Read the facts of a host, for `caravel validate --server`.
    ReadFacts,
    /// See in the web GUI which modules there are. Downloading them takes no right.
    ReadModule,
    /// Add a version of a module.
    PublishModule,
    /// See a host and its runs in the web GUI.
    SeeHost,
    /// Let a host in, or refuse it.
    AdmitHost,
    /// Read the audit log.
    ReadAudit,
    /// Run commands on a host, as root there. An admin may do so on all of them, by design.
    RunCommands,
    /// Look for new versions, and change the server to the newest.
    UpgradeServer,
    /// See in the web GUI how the server is set up, and which access tokens there are.
    SeeServer,
}

impl Action {
    fn words(self) -> &'static str {
        match self {
            Self::ReadFacts => "read facts",
            Self::ReadModule => "see modules",
            Self::PublishModule => "publish modules",
            Self::SeeHost => "see hosts",
            Self::AdmitHost => "let hosts in",
            Self::ReadAudit => "read the audit log",
            Self::RunCommands => "run commands",
            Self::UpgradeServer => "upgrade the server",
            Self::SeeServer => "see the server",
        }
    }
}

/// From the one that may do least to the one that may do most.
#[derive(
    Serialize,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Debug,
    clap::ValueEnum,
    Deserialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Sees all hosts, and changes nothing
    Viewer,
    /// Also lets hosts in, sees the audit log, and runs commands as root on every host
    Admin,
}

/// An action, and what it may be done to.
#[derive(Serialize, Clone, PartialEq, Debug)]
pub struct Right {
    pub action: Action,
    /// A name, in which `*` stands for any text.
    pub scope: String,
}

/// What someone may do. Nothing, unless it says so.
#[derive(Serialize, Clone, Default, PartialEq, Debug)]
#[serde(transparent)]
pub struct Rights(pub Vec<Right>);

const ALL: &str = "*";

impl Rights {
    /// Whether they may do this to what has this name.
    pub fn may(&self, action: Action, on: &str) -> bool {
        let mut rights = self.0.iter();
        rights.any(|right| right.action == action && fits(&right.scope, on))
    }

    /// Whether there is anything that they may do this to. For saying so early; [`Self::may`] still decides
    /// about each thing.
    pub fn may_some(&self, action: Action) -> bool {
        self.0.iter().any(|right| right.action == action)
    }

    /// Let them do this to what these patterns fit.
    pub fn allow(&mut self, action: Action, scopes: &[String]) -> Result<()> {
        for scope in scopes {
            let scope = scope.trim().to_lowercase();
            let odd = |c: char| !c.is_ascii_alphanumeric() && !"-_.*".contains(c);
            if scope.is_empty() || scope.len() > 253 || scope.contains(odd) {
                bail!("{scope:?} is not a name, or a pattern such as \"web*\"");
            }
            let right = Right { action, scope };
            if !self.0.contains(&right) {
                self.0.push(right);
            }
        }
        Ok(())
    }

    fn all(actions: &[Action]) -> Self {
        let right = |action: &Action| Right {
            action: *action,
            scope: ALL.into(),
        };
        Self(actions.iter().map(right).collect())
    }
}

impl Role {
    pub fn rights(self) -> Rights {
        // Also what their access tokens may do at most. The trigger `an_account_may_do_less` knows what a viewer keeps.
        let sees = [Action::SeeHost, Action::ReadModule, Action::ReadFacts];
        match self {
            Self::Viewer => Rights::all(&sees),
            Self::Admin => {
                let more = [
                    Action::AdmitHost,
                    Action::ReadAudit,
                    Action::RunCommands,
                    Action::PublishModule,
                    Action::UpgradeServer,
                    Action::SeeServer,
                ];
                Rights::all(&[&sees[..], &more].concat())
            }
        }
    }
}

/// Such as `read facts, publish modules (apache, web*)`.
impl std::fmt::Display for Rights {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut said: Vec<(Action, Vec<&str>)> = vec![];
        for Right { action, scope } in &self.0 {
            match said.iter_mut().find(|(a, _)| a == action) {
                Some((_, scopes)) => scopes.push(scope),
                None => said.push((*action, vec![scope])),
            }
        }
        for (n, (action, scopes)) in said.iter().enumerate() {
            let comma = if n > 0 { ", " } else { "" };
            write!(f, "{comma}{}", action.words())?;
            if !scopes.contains(&ALL) {
                write!(f, " ({})", scopes.join(", "))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_allowed_unless_it_is_said() {
        use Action::*;
        let mut rights = Rights::default();
        assert!(!rights.may(ReadFacts, "web1") && !rights.may(ReadFacts, "*"));
        let scopes = |all: &[&str]| all.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        rights
            .allow(PublishModule, &scopes(&["apache", "web_*"]))
            .unwrap();
        assert!(rights.may(PublishModule, "apache") && rights.may(PublishModule, "web_login"));
        for other in ["apache2", "web", "", "*", "xapache"] {
            assert!(!rights.may(PublishModule, other), "{other}");
        }
        assert!(!rights.may(ReadModule, "apache") && !rights.may(ReadFacts, "apache"));
        assert!(rights.may_some(PublishModule) && !rights.may_some(ReadModule));
        assert_eq!(rights.to_string(), "publish modules (apache, web_*)");
        for bad in ["", " ", "a b", "a/b", "a\n"] {
            assert!(rights.allow(ReadModule, &scopes(&[bad])).is_err() || bad == "a\n");
        }
    }

    #[test]
    fn a_viewer_only_looks() {
        for action in [
            Action::AdmitHost,
            Action::ReadAudit,
            Action::RunCommands,
            Action::PublishModule,
            Action::UpgradeServer,
            Action::SeeServer,
        ] {
            assert!(!Role::Viewer.rights().may_some(action));
            assert!(Role::Admin.rights().may(action, "web1"));
        }
        for role in [Role::Viewer, Role::Admin] {
            assert!(role.rights().may(Action::SeeHost, "web1"));
        }
    }
}

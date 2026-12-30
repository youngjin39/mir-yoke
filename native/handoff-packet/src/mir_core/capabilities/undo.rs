//! Takes an apply back that did not reach its last file.
//!
//! Each step is tried once, and one that fails does not end the others. Only the documents of the
//! account and the packages of the runtimes wait for the provider: documents that name another
//! provider than the one on the disk cannot be repaired by a command.
#![forbid(unsafe_code)]
use super::disk::{Before, Disk};
use super::enrollment::{self, State};
use super::files::{refused, rows, same};
use super::install;
use super::older::form;
use super::reader::{Reader, found, identity};
use super::system::Identity;
use crate::mir_cli::bootstrap::{Error, Host};
use crate::python_json::Value;
use std::path::PathBuf;

/// What the apply changed so far, and what was there before.
pub struct Undo {
    pub backup: PathBuf,
    /// The provider of before, when there was one.
    pub provider: Option<Identity>,
    pub receipt: Value,
    /// The agents that leave the project because only the provider keeps them now.
    pub given: Vec<String>,
    /// The files of the project that the apply manages.
    pub files: Vec<Before>,
    /// The lock of the project, then the documents of the account.
    pub documents: Vec<Before>,
    /// The new provider took its place.
    pub published: bool,
    /// The packages that the runtimes were told to have.
    pub registered: Option<Vec<String>>,
    pub derived: bool,
}
impl Undo {
    /// Every step that failed, in words; nothing when all is as before.
    pub fn run(
        &self,
        at: &Reader,
        project: Option<Identity>,
        disk: &mut Disk<impl Host>,
    ) -> Vec<String> {
        let mut faults = Vec::new();
        let mut told = |what: &dyn std::fmt::Display, outcome: Result<(), Error>| {
            let failed = outcome.err();
            faults.extend(failed.iter().map(|error| match &error.message[..] {
                // The words of the system name the path already.
                message if message.starts_with("[Errno ") => message.to_owned(),
                message => format!("{what}: {message}"),
            }));
            failed.is_none()
        };
        let provider = told(&at.active.display(), self.provider(at, disk));
        let project_root = at.project.display();
        let whole = identity(&at.project) == project;
        let whole = whole
            .then_some(())
            .ok_or_else(|| refused("it is another folder now"));
        let project = told(&project_root, whole);
        if project {
            for file in &self.files {
                told(&file.path.display(), file.restore(disk));
            }
            if self.derived {
                told(&"the derived files", install::derive(at, disk));
            }
        }
        if provider {
            let lock = at.lock_path();
            for document in &self.documents {
                if project || document.path != lock {
                    told(&document.path.display(), document.restore(disk));
                }
            }
            if let Some(plugins) = &self.registered {
                told(
                    &"the packages of the runtimes",
                    self.packages(at, plugins, disk),
                );
            }
        }
        faults
    }
    /// The folder of before goes back to its place. While it is not there, it stays as a proof. The
    /// new one leaves only when that folder is there to follow: sessions of the account read it.
    fn provider(&self, at: &Reader, disk: &mut Disk<impl Host>) -> Result<(), Error> {
        at.safe()?;
        let aside = self.provider.is_some() && identity(&self.backup) == self.provider;
        if self.published {
            if self.provider.is_some() && !aside {
                let backup = self.backup.display();
                return Err(refused(format!("{backup} is not the provider of before")));
            }
            disk.clear(&at.active, &at.home)?;
        }
        if aside {
            disk.rename(&self.backup, &at.active)?;
        }
        let back = match self.provider {
            None => matches!(found(&at.active), Some(None)),
            before => identity(&at.active) == before,
        };
        back.then_some(())
            .ok_or_else(|| refused("the provider of before is not in its place"))
    }
    /// The runtimes get the packages of before, when provider, documents and approvals agree.
    fn packages(
        &self,
        at: &Reader,
        plugins: &[String],
        disk: &mut Disk<impl Host>,
    ) -> Result<(), Error> {
        at.safe()?;
        let held = &self.receipt["plugins"];
        if !held.truthy() {
            if at.active.exists() {
                return Err(refused("no receipt says what they were"));
            }
            return install::uninstall(at, plugins, disk);
        }
        if form(&self.receipt, 1) {
            // It recorded neither the marketplaces nor the configuration that belongs to them.
            let message = "a configuration of today cannot put back those of 0.8.0";
            return Err(refused(message));
        }
        let mut before = at.clone();
        let bound = before.bound(&self.receipt)?;
        let approvals = State::read(at)?.recorded_approvals();
        if let Some(approvals) = approvals.clone().filter(|_| bound) {
            before.approvals = approvals;
            before.follow_provider()?;
        }
        let lock = before.lock()?;
        let config = &before.config;
        let server = rows(lock.as_ref().and_then(|lock| lock.get("plugins"))).all(|(name, row)| {
            let plugin = config.plugin(name).filter(|_| name == super::mcp::NAME);
            plugin.is_none_or(|p| same(row, &enrollment::metadata(config, p, &held[name])))
        });
        let mut state = State::read(&before)?;
        state.returning = true;
        let known = approvals.is_some_and(|approvals| same(&approvals, &before.approvals));
        let contents = state.proven(&before.approvals)?;
        let whole = contents.map(|contents| state.union(&contents.plugins));
        if !server || !known || whole.transpose()? != Some(true) {
            return Err(refused(
                "the provider of before does not agree with its documents",
            ));
        }
        let mut gone: Vec<_> = config.plugins.iter().map(|p| p.name.clone()).collect();
        gone.extend(plugins.iter().cloned());
        gone.sort();
        gone.dedup();
        let records = enrollment::records(&self.receipt, config, false)?;
        let lacking = install::install(&before, &records, &gone, held, disk)?;
        if lacking.is_empty() {
            return Ok(());
        }
        let lacking = lacking.join(" and ");
        Err(refused(format!("{lacking} does not have those of before")))
    }
}

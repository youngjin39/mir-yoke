//! Optional, create-only test declaration. Keep this preimage separate from adoption.
use super::{InitPlan, Outcome, PlanOptions, plan_with_options};
use crate::adoption_fs::{self, Identity};
use crate::test_console::{
    contract::{Check, Command, Contract, KEYS, id},
    digest,
    files::{FILE, KIT, entry, read},
    resolver::{Kit, resolve},
    suggestions,
};
use serde::Serialize;
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub(super) enum TestsReport {
    Planned(Box<TestsPlan>),
    Refused {
        path: &'static str,
        action: &'static str,
        reason: &'static str,
    },
}

#[derive(Debug, PartialEq, Serialize)]
pub(super) struct TestsPlan {
    path: &'static str,
    action: &'static str,
    origin: &'static str,
    contract: Contract,
    gaps: Vec<String>,
    digest: String,
    #[serde(skip)]
    root: PathBuf,
    #[serde(skip)]
    identity: Identity,
    #[serde(skip)]
    bytes: Vec<u8>,
    #[serde(skip)]
    kit: Option<Vec<u8>>,
}

fn profile_slug(root: &Path) -> Option<String> {
    let bytes = read(root, ".mir/repo-profile.toml").ok()??;
    let profile: toml::Value = std::str::from_utf8(&bytes).ok()?.parse().ok()?;
    let slug = profile.get("repo")?.get("slug")?.as_str()?;
    id(slug).then(|| slug.to_owned())
}

fn draft(
    root: &Path,
    record: Option<&Kit>,
    gaps: &mut Vec<String>,
) -> Result<Contract, &'static str> {
    // Many folders are numbered ("01.demo") and no valid ID; their Profile names the project.
    let project = record
        .map(|k| k.project.clone())
        .or_else(|| profile_slug(root))
        .or_else(|| root.file_name()?.to_str().map(str::to_owned))
        .filter(|p| id(p))
        .ok_or("invalid-project")?;
    let mut checks = Vec::new();
    if let Some(kit) = record {
        for key in KEYS {
            let recipe = match kit.recipe(key) {
                Ok(recipe) => recipe,
                Err(reason) => {
                    gaps.push(format!("{reason}.{key}"));
                    continue;
                }
            };
            let claim = match key {
                "generated_parity" => "reader",
                "lint" => "safety",
                _ => "product",
            };
            checks.push(Check {
                id: format!("kit.{key}"),
                level: "integration".into(),
                claim: claim.into(),
                command: Command::Kit { kit: key.into() },
                cwd: ".".into(),
                // The wrapper hides the framework, so its exit code is all that a run can read.
                adapter: "validator".into(),
                recipe,
                timeout_s: 180,
                // The plan shows the draft before `apply` writes it, and nothing starts a check
                // without a request that names it.
                admission: "auto".into(),
            });
        }
    }
    if checks.is_empty() {
        gaps.push("no-checks".into());
        gaps.extend(suggestions(root, None));
    }
    Ok(Contract {
        v: 1,
        kind: "contract".into(),
        project,
        scratch: "private".into(),
        checks,
    })
}

impl TestsPlan {
    fn prepare(root: PathBuf) -> Result<Self, &'static str> {
        let identity = adoption_fs::directory_identity(&root).map_err(|_| "unsafe-path")?;
        let existing = read(&root, FILE)?;
        let kit = read(&root, KIT)?;
        let record = kit
            .as_deref()
            .map(|b| Kit::parse(b).ok_or("invalid-kit"))
            .transpose()?;
        let mut gaps = vec!["backend-unavailable".into()];
        let (contract, bytes, action, origin) = if let Some(bytes) = existing {
            let c = Contract::parse(&bytes).ok_or("invalid-contract")?;
            for check in &c.checks {
                resolve(&c.project, check, record.as_ref())?;
            }
            (c, bytes, "skip", "existing")
        } else {
            let c = draft(&root, record.as_ref(), &mut gaps)?;
            let mut bytes = serde_json::to_vec_pretty(&c).map_err(|_| "invalid-contract")?;
            bytes.push(b'\n');
            let origin = if c.checks.is_empty() { "empty" } else { "kit" };
            (c, bytes, "create", origin)
        };
        Ok(Self {
            path: FILE,
            action,
            origin,
            contract,
            gaps,
            digest: String::new(),
            root,
            identity,
            bytes,
            kit,
        })
    }

    fn apply(&self) -> io::Result<()> {
        let root = &self.root;
        let changed = || io::Error::other("test plan changed");
        let existing = read(root, FILE).map_err(io::Error::other)?;
        if adoption_fs::directory_identity(root)? != self.identity
            || read(root, KIT).map_err(io::Error::other)? != self.kit
            || existing.as_ref() != (self.action == "skip").then_some(&self.bytes)
        {
            return Err(changed());
        }
        if existing.is_some() {
            return Ok(());
        }
        let pinned = entry(root, FILE)?;
        let path = root.join(FILE);
        pinned.verify_parent(root, &path)?;
        // Exclusive creation never replaces a competing file between proof and publication.
        let mut file = pinned.create(&pinned.name, 0o644)?;
        let result = (|| {
            file.write_all(&self.bytes)?;
            file.sync_all()?;
            pinned.verify_parent(root, &path)?;
            if !adoption_fs::owns_file(&pinned, &pinned.name, &file)
                || read(root, FILE).map_err(io::Error::other)?.as_ref() != Some(&self.bytes)
                || read(root, KIT).map_err(io::Error::other)? != self.kit
            {
                return Err(changed());
            }
            Ok(())
        })();
        if result.is_err() && adoption_fs::owns_file(&pinned, &pinned.name, &file) {
            pinned.unlink(&pinned.name, false)?;
        }
        result
    }
}

pub fn plan_with_tests(target: &Path, provider: Option<&str>, options: &PlanOptions) -> InitPlan {
    let resolved = std::path::absolute(target)
        .map(|dir| adoption_fs::resolve_ancestors(&dir).into_owned())
        .map_err(|_| "unsafe-path");
    let mut tests = match resolved.clone().and_then(TestsPlan::prepare) {
        Ok(tests) => tests,
        Err(reason) => {
            let git = if let Ok(target) = resolved
                && adoption_fs::directory_identity(&target).is_ok()
            {
                super::git_state(&target, target.join(".git").symlink_metadata().is_ok())
            } else {
                "none"
            };
            let mut plan = InitPlan::new(Outcome::Blocked(reason), git, vec![]);
            plan.tests = Some(TestsReport::Refused {
                path: FILE,
                action: "refuse",
                reason,
            });
            return plan;
        }
    };
    let mut plan = plan_with_options(&tests.root, provider, options);
    if let Some(conversion) = plan.conversion() {
        // A Kit conversion can change the delivery form in the same invocation.
        let rewritten = conversion
            .operations
            .iter()
            .find(|op| op.path == KIT)
            .and_then(|op| op.bytes.as_ref());
        let Ok(operations) = serde_json::to_vec(&conversion.operations) else {
            return InitPlan::new(Outcome::Blocked("invalid-plan"), plan.git, vec![]);
        };
        tests.digest = digest(&[
            b"test-plan-v1",
            tests.root.as_os_str().as_encoded_bytes(),
            tests.action.as_bytes(),
            &tests.bytes,
            tests.kit.as_deref().unwrap_or_default(),
            &operations,
        ]);
        if let Some(bytes) = rewritten {
            tests.kit = Some(bytes.clone());
        }
        if let Some(renew) = &mut plan.renew {
            renew.cover(&tests.digest);
        }
        plan.tests = Some(TestsReport::Planned(Box::new(tests)));
    }
    plan
}

impl InitPlan {
    pub fn tests_root(&self) -> Option<&Path> {
        match &self.tests {
            Some(TestsReport::Planned(tests)) => Some(&tests.root),
            _ => None,
        }
    }

    pub fn tests_digest(&self) -> Option<&str> {
        match &self.tests {
            Some(TestsReport::Planned(tests)) => Some(&tests.digest),
            _ => None,
        }
    }

    pub fn apply_tests(&self) -> io::Result<Option<&'static str>> {
        let tests = match &self.tests {
            None => return Ok(None),
            Some(TestsReport::Refused { reason, .. }) => return Err(io::Error::other(*reason)),
            Some(TestsReport::Planned(tests)) => tests,
        };
        if self.git() != "root"
            || self.conversion().is_none_or(|c| c.state == "refused")
            || adoption_fs::directory_identity(&tests.root)? != tests.identity
            || read(&tests.root, KIT).map_err(io::Error::other)? != tests.kit
            || adoption_fs::reparse(&tests.root.join(".git").symlink_metadata()?)
            || !super::plan_conversion(&tests.root).is_some_and(|c| c.state == "converted")
        {
            return Err(io::Error::other("tests require a converted Git root"));
        }
        tests.apply()?;
        Ok(Some(tests.action))
    }
}

use super::{Check, Digest, Error, Facts, Outcome, Probe, Row, Snapshot};
use crate::adoption_fs::{self, Move, Parent, opened};
use std::{
    ffi::{CString, OsStr, OsString},
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    thread,
    time::{Duration, Instant},
};

const LIMIT: usize = 262_144;
const DIRECTORY: &std::ffi::CStr = c"pre-tool-guard";

struct Store {
    root: Parent,
    directory: File,
    created: bool,
    name: OsString,
    uid: u32,
    cutoff: Option<Instant>,
}

fn path_error(error: io::Error) -> Error {
    match error.raw_os_error() {
        Some(libc::ELOOP | libc::ENOTDIR | libc::EISDIR) => Error::Unsafe,
        _ => Error::Io(error),
    }
}

fn remove_empty_directory(root: &Parent) {
    // unlinkat with AT_REMOVEDIR only removes an empty directory and never
    // follows a link in the final component. A same-user process that ignores
    // the advisory lock and swaps the directory during cleanup is outside
    // the contract.
    let _ = root.unlink(&root.name, true);
}

fn directory(root: &File, uid: u32) -> Result<Option<File>, Error> {
    // SAFETY: root is a live directory descriptor and the name is static.
    let child = opened(unsafe {
        libc::openat(
            root.as_raw_fd(),
            DIRECTORY.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    });
    match child {
        Ok(child) => {
            let metadata = child.metadata()?;
            if metadata.uid() != uid || metadata.mode() & 0o7777 != 0o700 {
                return Err(Error::Unsafe);
            }
            Ok(Some(child))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(path_error(error)),
    }
}

fn try_lock(file: &File, start: Instant, wait: Duration) -> Result<(), Error> {
    loop {
        if !wait.is_zero() && start.elapsed() >= wait {
            return Err(Error::Busy);
        }
        // SAFETY: flock borrows the live descriptor. Closing it drops the lock.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if !matches!(
            error.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
        ) {
            return Err(error.into());
        }
        let remaining = wait.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Err(Error::Busy);
        }
        thread::sleep(remaining.min(Duration::from_millis(2)));
    }
}

/// The cutoff instant itself is already past.
fn expired(now: Instant, cutoff: Option<Instant>) -> bool {
    cutoff.is_some_and(|cutoff| now >= cutoff)
}

/// Wait at most the smaller of `wait` and the time left to the cutoff, and
/// decide expiry after the lock call returns, whether it locked or gave up.
fn lock_until(
    file: &File,
    start: Instant,
    wait: Duration,
    cutoff: Option<Instant>,
) -> Result<(), Error> {
    let wait = cutoff.map_or(wait, |cutoff| {
        wait.min(cutoff.saturating_duration_since(start))
    });
    let locked = try_lock(file, start, wait);
    if expired(Instant::now(), cutoff) {
        return Err(Error::Deadline);
    }
    locked
}

/// Points where a write checks the cutoff before its next phase starts. A
/// blocking call already in flight can still overrun the cutoff.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Save,
    Latch,
    Stage,
    Rename,
    SyncDirectory,
    SyncRoot,
}

fn gate(cutoff: Option<Instant>, phase: Phase) -> Result<(), Error> {
    if expired(seam::now(phase), cutoff) {
        return Err(Error::Deadline);
    }
    Ok(())
}

#[cfg(not(test))]
mod seam {
    pub(super) fn now(_: super::Phase) -> std::time::Instant {
        std::time::Instant::now()
    }
}

/// Test clock: once a gate reaches the armed phase, every later gate on this
/// thread reads a time one hour ahead. Dropping `Armed` disarms.
#[cfg(test)]
mod seam {
    use super::Phase;
    use std::{
        cell::RefCell,
        time::{Duration, Instant},
    };

    thread_local! {
        static STATE: RefCell<(Option<Phase>, bool, Vec<Phase>)> =
            const { RefCell::new((None, false, Vec::new())) };
    }

    pub(super) struct Armed;

    impl Drop for Armed {
        fn drop(&mut self) {
            STATE.with_borrow_mut(|state| *state = (None, false, Vec::new()));
        }
    }

    pub(super) fn arm(phase: Phase) -> Armed {
        STATE.with_borrow_mut(|state| *state = (Some(phase), false, Vec::new()));
        Armed
    }

    /// Gates reached since arming, in order.
    pub(super) fn reached() -> Vec<Phase> {
        STATE.with_borrow(|state| state.2.clone())
    }

    pub(super) fn now(phase: Phase) -> Instant {
        STATE.with_borrow_mut(|(armed, jumped, log)| {
            if armed.is_some() {
                log.push(phase);
            }
            *jumped |= *armed == Some(phase);
            Instant::now() + Duration::from_secs(if *jumped { 3600 } else { 0 })
        })
    }
}

impl Store {
    fn open(facts: &Facts<'_>, write: bool) -> Result<Option<Self>, Error> {
        Self::open_until(facts, write, None)
    }

    fn open_until(
        facts: &Facts<'_>,
        write: bool,
        cutoff: Option<Instant>,
    ) -> Result<Option<Self>, Error> {
        if expired(Instant::now(), cutoff) {
            return Err(Error::Deadline);
        }
        let mut root_entry =
            adoption_fs::parent(facts.state_root, &facts.state_root.join("pre-tool-guard"))
                .map_err(path_error)?;
        root_entry.directory = root_entry.sync_file().map_err(path_error)?;
        let root = &root_entry.directory;
        if root.metadata()?.uid() != facts.account_uid {
            return Err(Error::Unsafe);
        }
        let start = Instant::now();
        // Serialize directory creation. A writer holds the root lock through
        // mutation only if it created the child and may need to clean it up.
        if write {
            lock_until(root, start, facts.lock_wait, cutoff)?;
        }
        let (child, created) = match directory(root, facts.account_uid)? {
            Some(child) => (child, false),
            None if write => {
                // SAFETY: root is pinned and DIRECTORY is a static basename.
                let created =
                    unsafe { libc::mkdirat(root.as_raw_fd(), DIRECTORY.as_ptr(), 0o700) } == 0;
                if !created {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::AlreadyExists {
                        return Err(path_error(error));
                    }
                }
                match directory(root, facts.account_uid)
                    .and_then(|child| child.ok_or(Error::Unsafe))
                {
                    Ok(child) => (child, created),
                    Err(error) => {
                        if created {
                            remove_empty_directory(&root_entry);
                        }
                        return Err(error);
                    }
                }
            }
            None => return Ok(None),
        };
        // Keep the root descriptor for fsync while allowing other writers to
        // reach the child lock on an existing directory.
        // SAFETY: flock borrows the live root descriptor.
        if write && !created && unsafe { libc::flock(root.as_raw_fd(), libc::LOCK_UN) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        if write && let Err(error) = lock_until(&child, start, facts.lock_wait, cutoff) {
            if created && adoption_fs::owns_file(&root_entry, &root_entry.name, &child) {
                remove_empty_directory(&root_entry);
            }
            return Err(error);
        }
        Ok(Some(Self {
            root: root_entry,
            directory: child,
            created,
            name: format!("{}.json", facts.host_id.as_str()).into(),
            uid: facts.account_uid,
            cutoff,
        }))
    }

    fn entry(&self, name: &OsStr) -> io::Result<Parent> {
        Ok(Parent {
            directory: self.directory.try_clone()?,
            name: name.to_owned(),
        })
    }

    fn check_file(&self, metadata: &std::fs::Metadata) -> Result<(), Error> {
        if !metadata.is_file()
            || metadata.nlink() != 1
            || metadata.uid() != self.uid
            || metadata.mode() & 0o7777 != 0o600
        {
            return Err(Error::Unsafe);
        }
        Ok(())
    }

    fn open_file(&self, entry: &Parent) -> Result<Option<File>, Error> {
        for _ in 0..32 {
            if expired(Instant::now(), self.cutoff) {
                return Err(Error::Deadline);
            }
            let file = match entry.open_file() {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(path_error(error)),
            };
            let metadata = file.metadata()?;
            // Rename can retire a descriptor between open and fstat. Reopen
            // the name so validation still requires one link.
            if metadata.nlink() != 0 {
                self.check_file(&metadata)?;
                return Ok(Some(file));
            }
            // Linux drops the link before it moves the name, so a writer that is
            // interrupted there leaves a retired file under the name for a moment.
            thread::sleep(Duration::from_millis(1));
        }
        Err(Error::Busy)
    }

    fn read(&self, facts: &Facts<'_>) -> Result<Snapshot, Error> {
        let Some(file) = self.open_file(&self.entry(&self.name)?)? else {
            return Ok(Snapshot::default());
        };
        let mut bytes = Vec::new();
        file.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > LIMIT {
            return Err(Error::Oversize);
        }
        let mut snapshot: Snapshot = serde_json::from_slice(&bytes).map_err(|_| Error::Corrupt)?;
        snapshot.validate(&facts.host_id)?;
        Ok(snapshot)
    }

    fn remove_stale_stage(&self, stage: &Parent) -> Result<(), Error> {
        let unsafe_stage = || Error::UnsafeStage(stage.name.clone());
        let name = CString::new(stage.name.as_bytes()).map_err(|_| unsafe_stage())?;
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: the pinned parent, C basename and writable stat slot are live.
        if unsafe {
            libc::fstatat(
                stage.directory.as_raw_fd(),
                name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            return if io::Error::last_os_error().kind() == io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(unsafe_stage())
            };
        }
        // SAFETY: successful fstatat initialized stat.
        let stat = unsafe { stat.assume_init() };
        if stat.st_mode & libc::S_IFMT != libc::S_IFREG
            || stat.st_mode & (0o7777 & !0o600) != 0
            || stat.st_uid != self.uid
            || stat.st_nlink != 1
        {
            return Err(unsafe_stage());
        }

        // A same-user process that ignores the advisory lock and replaces the
        // staging entry between validation and unlink is outside the contract.
        stage.unlink(&stage.name, false).map_err(|_| unsafe_stage())
    }

    fn save(&self, bytes: &[u8]) -> Result<(), Error> {
        let mut stage_name = self.name.clone();
        stage_name.push(".stage");
        let stage = self.entry(&stage_name)?;
        let destination = self.entry(&self.name)?;
        // An interrupted writer can leave the staging name behind. Clean only
        // a verified private regular file, using the pinned parent throughout.
        self.remove_stale_stage(&stage)?;

        gate(self.cutoff, Phase::Stage)?;
        let mut file = stage.create(&stage.name, 0o600).map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                Error::UnsafeStage(stage.name.clone())
            } else {
                path_error(error)
            }
        })?;
        let published = (|| {
            adoption_fs::set_mode(&file, 0o600)?;
            self.check_file(&file.metadata()?)?;
            file.write_all(bytes)?;
            file.flush()?;
            file.sync_all()?;
            if !adoption_fs::owns_file(&stage, &stage.name, &file) {
                return Err(Error::Unsafe);
            }
            gate(self.cutoff, Phase::Rename)?;
            Move {
                source: self.entry(&stage.name)?,
                destination,
            }
            .rename()
            .map_err(path_error)
        })();
        if published.is_err() && adoption_fs::owns_file(&stage, &stage.name, &file) {
            let _ = stage.unlink(&stage.name, false);
        }
        published?;
        // The rename published the new snapshot, so it is never retried or
        // rolled back. An expiry from here on skips the remaining syncs and,
        // like a failed sync, answers Durability.
        for (directory, phase) in [
            (&self.directory, Phase::SyncDirectory),
            (&self.root.directory, Phase::SyncRoot),
        ] {
            if gate(self.cutoff, phase).is_err() {
                return Err(Error::Durability(io::ErrorKind::TimedOut.into()));
            }
            directory.sync_all().map_err(Error::Durability)?;
        }
        Ok(())
    }
}

pub(super) fn encode(snapshot: &Snapshot) -> Result<Vec<u8>, Error> {
    let mut value = serde_json::to_value(snapshot).map_err(|_| Error::Corrupt)?;
    value.sort_all_objects();
    let mut bytes = serde_json::to_vec_pretty(&value).map_err(|_| Error::Corrupt)?;
    bytes.push(b'\n');
    if bytes.len() > LIMIT {
        return Err(Error::Full);
    }
    Ok(bytes)
}

pub(super) fn check_capacity(snapshot: &Snapshot) -> Result<(), Error> {
    const MAX_TIME: u64 = u64::MAX;
    let digest = Digest::new(&"0".repeat(64))?;
    let mut reserved = snapshot.clone();
    for scope in &mut reserved.scopes {
        let open = scope.rows.iter().filter(|row| row.open).count() as u64;
        if open == 0 {
            continue;
        }
        scope.revision = scope.revision.checked_add(open).ok_or(Error::Full)?;
        scope.latest_check = Some(Check {
            outcome: Outcome::Unknown,
            utc_ms: MAX_TIME,
        });
        for row in scope.rows.iter_mut().filter(|row| row.open) {
            let mut closed = row.clone();
            closed.open = false;
            closed.latest_reprobe = None;
            closed.closure = Some(Probe {
                host_id: scope.host_id.clone(),
                account_id: scope.account_id.clone(),
                key: scope.key.clone(),
                pins: scope.pins.clone(),
                class: row.class,
                observation_revision: row.revision,
                outcome: Outcome::Pass,
                utc_ms: MAX_TIME,
                receipt_digest: digest.clone(),
                observed_package: Some(scope.pins.expected_package.clone()),
                observed_native: Some(scope.pins.expected_native.clone()),
                observed_registration: Some(scope.pins.registration.clone()),
                observed_marker_version: Some(scope.pins.marker_version),
            });
            if encoded_row_len(&closed)? > encoded_row_len(row)? {
                *row = closed;
            }
        }
    }
    encode(&reserved).map(|_| ())
}

fn encoded_row_len(row: &Row) -> Result<usize, Error> {
    // The row is four levels deep in the snapshot's canonical JSON.
    serde_json::to_vec_pretty(&[[[[row]]]])
        .map(|bytes| bytes.len())
        .map_err(|_| Error::Corrupt)
}

pub(super) fn read(facts: &Facts<'_>) -> Result<Snapshot, Error> {
    Store::open(facts, false)?.map_or_else(|| Ok(Snapshot::default()), |store| store.read(facts))
}

pub(super) fn update(
    facts: &Facts<'_>,
    mutate: impl FnOnce(&mut Snapshot) -> Result<u64, Error>,
) -> Result<u64, Error> {
    update_until(facts, None, mutate)
}

pub(super) fn update_until(
    facts: &Facts<'_>,
    cutoff: Option<Instant>,
    mutate: impl FnOnce(&mut Snapshot) -> Result<u64, Error>,
) -> Result<u64, Error> {
    let store = Store::open_until(facts, true, cutoff)?.ok_or(Error::Unsafe)?;
    let result = (|| {
        let mut original = store.read(facts)?;
        let mut next = original.clone();
        let transition = mutate(&mut next).and_then(|revision| {
            check_capacity(&next)?;
            Ok((revision, encode(&next)?))
        });
        match transition {
            Ok((revision, bytes)) => {
                gate(store.cutoff, Phase::Save)?;
                store.save(&bytes)?;
                Ok(revision)
            }
            Err(Error::Full) => {
                if !original.overflow {
                    gate(store.cutoff, Phase::Latch)?;
                    original.overflow = true;
                    store.save(&encode(&original)?)?;
                }
                Err(Error::Full)
            }
            Err(error) => Err(error),
        }
    })();
    if result.is_err()
        && store.created
        && adoption_fs::owns_file(&store.root, &store.root.name, &store.directory)
    {
        remove_empty_directory(&store.root);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard_supply_state::Token;
    use std::{
        fs,
        os::unix::{fs::PermissionsExt, net::UnixStream},
    };

    #[test]
    fn existing_child_publish_requires_root_sync() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let child = root.join("pre-tool-guard");
        fs::create_dir(&child).unwrap();
        fs::set_permissions(&child, fs::Permissions::from_mode(0o700)).unwrap();
        let facts = Facts {
            state_root: &root,
            account_uid: fs::metadata(&root).unwrap().uid(),
            host_id: Token::new("host-a").unwrap(),
            account_id: Token::new("account-a").unwrap(),
            lock_wait: Duration::ZERO,
        };
        let mut store = Store::open(&facts, true).unwrap().unwrap();
        assert!(!store.created);
        let (socket, _peer) = UnixStream::pair().unwrap();
        store.root.directory = File::from(std::os::fd::OwnedFd::from(socket));
        assert!(store.root.directory.sync_all().is_err());
        let bytes = encode(&Snapshot::default()).unwrap();
        assert!(matches!(store.save(&bytes), Err(Error::Durability(_))));
        assert_eq!(fs::read(child.join("host-a.json")).unwrap(), bytes);
    }

    #[test]
    fn second_lock_respects_deadline_and_zero_attempt() {
        let temp = tempfile::tempdir().unwrap();
        let child = temp.path().join("child");
        fs::create_dir(&child).unwrap();
        let root_lock = File::open(temp.path()).unwrap();
        let child_lock = File::open(&child).unwrap();
        let start = Instant::now();
        try_lock(&root_lock, start, Duration::ZERO).unwrap();
        let expired = start - Duration::from_secs(1);
        assert!(matches!(
            try_lock(&child_lock, expired, Duration::from_millis(25)),
            Err(Error::Busy)
        ));
        try_lock(&child_lock, expired, Duration::ZERO).unwrap();
        assert!(matches!(
            try_lock(&File::open(child).unwrap(), expired, Duration::ZERO),
            Err(Error::Busy)
        ));
    }

    #[test]
    fn guard_record_cutoff_stops_snapshot_retries() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let facts = Facts {
            state_root: &root,
            account_uid: fs::metadata(&root).unwrap().uid(),
            host_id: Token::new("host-a").unwrap(),
            account_id: Token::new("account-a").unwrap(),
            lock_wait: Duration::from_secs(2),
        };
        let later = Instant::now() + Duration::from_secs(5);
        let mut store = Store::open_until(&facts, true, Some(later))
            .unwrap()
            .unwrap();
        store.save(&encode(&Snapshot::default()).unwrap()).unwrap();
        assert!(store.read(&facts).is_ok());
        store.cutoff = Some(Instant::now());
        assert!(matches!(store.read(&facts), Err(Error::Deadline)));
    }

    #[test]
    fn guard_record_cutoff_includes_its_instant() {
        let now = Instant::now();
        assert!(expired(now, Some(now)));
        assert!(!expired(now, Some(now + Duration::from_millis(1))));
        assert!(!expired(now, None));
    }
}

#[cfg(test)]
mod verified_host_checks {
    use super::super::*;
    use serde::Deserialize;
    use serde_json::{Value, json};
    use std::{
        fs,
        os::unix::fs::{MetadataExt, PermissionsExt},
        path::{Path, PathBuf},
        time::Duration,
    };

    struct State {
        _temp: tempfile::TempDir,
        root: PathBuf,
    }
    impl State {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap().join("state");
            fs::create_dir(&root).unwrap();
            Self { _temp: temp, root }
        }
        fn facts(&self) -> Facts<'_> {
            facts(&self.root)
        }
        fn dir(&self) -> PathBuf {
            self.root.join("pre-tool-guard")
        }
        fn file(&self) -> PathBuf {
            self.dir().join("host-a.json")
        }
        fn install(&self, bytes: &[u8]) {
            if !self.dir().exists() {
                fs::create_dir(self.dir()).unwrap();
                chmod(&self.dir(), 0o700);
            }
            fs::write(self.file(), bytes).unwrap();
            chmod(&self.file(), 0o600);
        }
        fn edit(&self, change: impl FnOnce(&mut Value)) {
            let mut record = serde_json::from_slice(&fs::read(self.file()).unwrap()).unwrap();
            change(&mut record);
            self.install(&serde_json::to_vec(&record).unwrap());
        }
    }

    fn facts(root: &Path) -> Facts<'_> {
        Facts {
            state_root: root,
            account_uid: fs::metadata(root).unwrap().uid(),
            host_id: token("host-a"),
            account_id: token("account-a"),
            lock_wait: Duration::from_secs(8),
        }
    }
    fn token(value: &str) -> Token {
        Token::new(value).unwrap()
    }
    fn key(release: &str) -> ScopeKey {
        ScopeKey {
            cli: Cli::Codex,
            entry_class: EntryClass::CleanSettings,
            release_id: token(release),
        }
    }
    fn pins() -> Pins {
        serde_json::from_value(json!({
            "target": "fixture-target",
            "cli_version": "1.2.3",
            "release_commit": "1".repeat(40),
            "expected_package": "2".repeat(64),
            "expected_native": "3".repeat(64),
            "registration": "4".repeat(64),
            "marker_version": "v1"
        }))
        .unwrap()
    }
    fn observation(failure: FailureSource, utc_ms: u64) -> Observation {
        let pins = pins();
        Observation {
            failure,
            utc_ms,
            timing_ms: 8,
            stage: Some(ProbeStage::WorkerExit),
            os_error: Some(2),
            observed_package: Some(pins.expected_package),
            observed_native: Some(pins.expected_native),
            observed_registration: Some(pins.registration),
            observed_marker_version: Some(pins.marker_version),
        }
    }
    fn launch_failure() -> Observation {
        observation(
            FailureSource::Launcher(LauncherFailure::FailedLaunch),
            START,
        )
    }
    fn probe(facts: &Facts<'_>, key: &ScopeKey, revision: u64, outcome: Outcome) -> Probe {
        let pins = pins();
        Probe {
            host_id: facts.host_id.clone(),
            account_id: facts.account_id.clone(),
            key: key.clone(),
            pins: pins.clone(),
            class: FailureClass::FailedLaunch,
            observation_revision: revision,
            outcome,
            utc_ms: START + 10,
            receipt_digest: Digest::new(&"5".repeat(64)).unwrap(),
            observed_package: Some(pins.expected_package),
            observed_native: Some(pins.expected_native),
            observed_registration: Some(pins.registration),
            observed_marker_version: Some(pins.marker_version),
        }
    }
    fn chmod(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    const START: u64 = 1_700_000_000_000;
    const RECORDS: &str = include_str!("../../tests/fixtures/guard-state/records.json");
    const README: &str = include_str!("../../tests/fixtures/guard-state/README.md");

    use crate::digest;

    fn host_check(probe: Probe) -> HostCheck {
        host_check_from_verified_facts(probe)
    }

    #[test]
    fn guard_record_source_policy_is_enforced() {
        assert!(
            serde_json::from_value::<FailureSource>(json!({
                "source": "launcher", "reason": "plugin_absent"
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<FailureSource>(json!({
                "source": "launcher", "reason": "hook_skipped"
            }))
            .is_err()
        );
        let state = State::new();
        let (facts, key, pins) = (state.facts(), key("r1"), pins());
        record_failure(&facts, &key, &pins, launch_failure()).unwrap();
        assert!(
            serde_json::from_value::<Reprobe>(json!({
                "source": "host_check", "probe": probe(&facts, &key, 1, Outcome::Pass)
            }))
            .is_err()
        );
        for (offset, witness) in [Reprobe::Launcher, Reprobe::LiveCliWitness]
            .into_iter()
            .enumerate()
        {
            let evidence = Probe {
                utc_ms: START + 11 + offset as u64,
                ..probe(&facts, &key, 1, Outcome::Pass)
            };
            record_reprobe(&facts, &key, &pins, witness(evidence)).unwrap();
            assert!(read(&facts).unwrap().scopes[0].rows[0].open);
        }
        apply_reprobe(
            &facts,
            &key,
            &pins,
            host_check(probe(&facts, &key, 1, Outcome::Pass)),
        )
        .unwrap();
        let closed = read(&facts).unwrap();
        let row = &closed.scopes[0].rows[0];
        assert!(!row.open);
        assert_eq!(row.closure.as_ref().unwrap().utc_ms, START + 10);
        assert!(row.latest_reprobe.is_none());
        for failure in [
            FailureSource::HostCheck(FailureReason::PluginAbsent),
            FailureSource::HostCheck(FailureReason::PluginWrongDigest),
            FailureSource::LiveCliWitness(FailureReason::HookSkipped),
            FailureSource::LiveCliWitness(FailureReason::HookUntrusted),
            FailureSource::Launcher(LauncherFailure::MissingCapability),
            FailureSource::Launcher(LauncherFailure::Timeout),
        ] {
            record_failure(&facts, &key, &pins, observation(failure, START + 20)).unwrap();
        }
        let state = read(&facts).unwrap();
        let rows = &state.scopes[0].rows;
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[1].reason, FailureReason::HookUntrusted);
        assert_eq!(rows[1].count, 2);
        assert_eq!(rows[3].reason, FailureReason::PluginWrongDigest);
        assert_eq!(rows[3].count, 2);
    }

    #[test]
    fn guard_reprobe_cannot_clear_a_newer_failure() {
        let state = State::new();
        let (facts, key, pins) = (state.facts(), key("r1"), pins());
        record_failure(&facts, &key, &pins, launch_failure()).unwrap();
        record_failure(
            &facts,
            &key,
            &pins,
            observation(
                FailureSource::HostCheck(FailureReason::FailedLaunch),
                START + 1,
            ),
        )
        .unwrap();
        assert!(matches!(
            mark_exported(&facts, &key, 2),
            Err(Error::Conflict)
        ));
        let original = fs::read(state.file()).unwrap();
        for revision in [1, 3, 99] {
            assert!(matches!(
                apply_reprobe(
                    &facts,
                    &key,
                    &pins,
                    host_check(probe(&facts, &key, revision, Outcome::Pass))
                ),
                Err(Error::Conflict)
            ));
            assert_eq!(fs::read(state.file()).unwrap(), original);
        }
        for (offset, outcome) in [Outcome::Fail, Outcome::Unknown].into_iter().enumerate() {
            let probe = Probe {
                utc_ms: START + 10 + offset as u64,
                ..probe(&facts, &key, 2, outcome)
            };
            apply_reprobe(&facts, &key, &pins, host_check(probe)).unwrap();
            let snapshot = read(&facts).unwrap();
            let row = &snapshot.scopes[0].rows[0];
            assert!(row.open);
            assert_eq!(row.count, 2);
            assert_eq!(row.latest_reprobe.as_ref().unwrap().probe.outcome, outcome);
        }
        apply_reprobe(
            &facts,
            &key,
            &pins,
            host_check(probe(&facts, &key, 2, Outcome::Pass)),
        )
        .unwrap();
        let closed = read(&facts).unwrap();
        assert!(!closed.scopes[0].rows[0].open);
        assert!(matches!(
            mark_exported(&facts, &key, 2),
            Err(Error::Conflict)
        ));
        mark_exported(&facts, &key, closed.scopes[0].revision).unwrap();
        record_failure(
            &facts,
            &key,
            &pins,
            observation(
                FailureSource::Launcher(LauncherFailure::FailedLaunch),
                START + 20,
            ),
        )
        .unwrap();
        let state = read(&facts).unwrap();
        let scope = &state.scopes[0];
        let row = &scope.rows[0];
        assert!(!scope.exported);
        assert!(row.open);
        assert_eq!(row.count, 1);
        assert_eq!(row.first_utc_ms, START + 20);
        assert!(row.latest_reprobe.is_none());
        assert!(row.closure.is_none());
    }

    #[test]
    fn guard_record_requires_host_closure_proof() {
        let state = State::new();
        let (facts, key, pins) = (state.facts(), key("r1"), pins());
        record_failure(&facts, &key, &pins, launch_failure()).unwrap();
        record_reprobe(
            &facts,
            &key,
            &pins,
            Reprobe::Launcher(probe(&facts, &key, 1, Outcome::Pass)),
        )
        .unwrap();
        let open = fs::read(state.file()).unwrap();
        state.edit(|record| record["scopes"][0]["rows"][0]["open"] = json!(false));
        assert!(matches!(read(&facts), Err(Error::Corrupt)));
        assert!(matches!(
            mark_exported(&facts, &key, 2),
            Err(Error::Corrupt)
        ));
        state.install(&open);
        let pass = probe(&facts, &key, 1, Outcome::Pass);
        let check = host_check(pass.clone());
        state.edit(|record| record["scopes"][0]["rows"][0]["closure"] = json!(pass));
        assert!(matches!(read(&facts), Err(Error::Corrupt)));
        state.install(&open);
        apply_reprobe(&facts, &key, &pins, check.clone()).unwrap();
        let newer = Probe {
            utc_ms: START + 20,
            ..probe(&facts, &key, 1, Outcome::Unknown)
        };
        assert!(matches!(
            record_reprobe(&facts, &key, &pins, Reprobe::LiveCliWitness(newer)),
            Err(Error::Conflict)
        ));
        let snapshot = read(&facts).unwrap();
        let row = &snapshot.scopes[0].rows[0];
        assert_eq!(row.closure, Some(pass));
        assert!(row.latest_reprobe.is_none());
        let closed = fs::read(state.file()).unwrap();
        for (field, invalid) in [
            ("class", json!("timeout")),
            ("observation_revision", json!(2)),
            ("outcome", json!("unknown")),
            ("observed_package", Value::Null),
        ] {
            state.install(&closed);
            state.edit(|record| record["scopes"][0]["rows"][0]["closure"][field] = invalid);
            assert!(matches!(read(&facts), Err(Error::Corrupt)), "{field}");
        }
        state.install(&closed);
        state.edit(|record| {
            record["scopes"][0]["rows"][0]["latest_reprobe"] = json!({
                "source": "launcher", "probe": probe(&facts, &key, 1, Outcome::Pass)
            });
        });
        assert!(matches!(read(&facts), Err(Error::Corrupt)));
        state.install(&closed);
        state
            .edit(|record| record["scopes"][0]["rows"][0]["closure"]["source"] = json!("launcher"));
        assert!(matches!(read(&facts), Err(Error::Corrupt)));
        state.install(&closed);
        assert!(matches!(
            apply_reprobe(&facts, &key, &pins, check),
            Err(Error::Replay)
        ));
        assert_eq!(fs::read(state.file()).unwrap(), closed);
    }

    #[test]
    fn guard_record_pins_are_immutable_but_observations_can_recover() {
        let state = State::new();
        let (facts, key, pins) = (state.facts(), key("r1"), pins());
        let absent = Observation {
            observed_package: None,
            ..observation(FailureSource::HostCheck(FailureReason::PluginAbsent), START)
        };
        assert_eq!(record_failure(&facts, &key, &pins, absent).unwrap(), 1);
        assert!(
            read(&facts).unwrap().scopes[0].rows[0]
                .observed_package
                .is_none()
        );
        let before = fs::read(state.file()).unwrap();
        let other = Pins {
            registration: Digest::new(&"6".repeat(64)).unwrap(),
            ..pins.clone()
        };
        let pass = Probe {
            class: FailureClass::PluginUnavailable,
            ..probe(&facts, &key, 1, Outcome::Pass)
        };
        assert!(matches!(
            record_failure(&facts, &key, &other, launch_failure()),
            Err(Error::PinMismatch)
        ));
        assert!(matches!(
            apply_reprobe(&facts, &key, &other, host_check(pass.clone())),
            Err(Error::PinMismatch)
        ));
        assert!(matches!(
            record_reprobe(&facts, &key, &other, Reprobe::Launcher(pass.clone())),
            Err(Error::PinMismatch)
        ));
        assert_eq!(fs::read(state.file()).unwrap(), before);
        let wrong = Probe {
            observed_package: None,
            ..pass.clone()
        };
        assert_eq!(
            apply_reprobe(&facts, &key, &pins, host_check(wrong)).unwrap(),
            2
        );
        assert!(read(&facts).unwrap().scopes[0].rows[0].open);
        let repaired = Probe {
            utc_ms: START + 11,
            ..pass
        };
        assert_eq!(
            apply_reprobe(&facts, &key, &pins, host_check(repaired)).unwrap(),
            3
        );
        let snapshot = read(&facts).unwrap();
        assert_eq!(snapshot.scopes[0].pins, pins);
        let row = &snapshot.scopes[0].rows[0];
        assert!(!row.open);
        assert!(row.observed_package.is_none());
        let actual = &row.closure.as_ref().unwrap().observed_package;
        assert_eq!(actual.as_ref(), Some(&pins.expected_package));
    }

    #[test]
    fn guard_record_bounds_scopes_and_marks_overflow() {
        let state = State::new();
        let facts = state.facts();
        let pins = pins();
        for n in 0..32 {
            let o = observation(
                FailureSource::Launcher(LauncherFailure::FailedLaunch),
                START + n,
            );
            record_failure(&facts, &key(&format!("r{n:02}")), &pins, o).unwrap();
        }
        let mut expected = read(&facts).unwrap();
        assert!(!expected.overflow);

        let extra = key("r32");
        assert!(matches!(
            record_failure(&facts, &extra, &pins, launch_failure()),
            Err(Error::Full)
        ));
        expected.overflow = true;
        assert_eq!(read(&facts).unwrap(), expected);
        let bytes = fs::read(state.file()).unwrap();
        assert!(matches!(
            record_failure(&facts, &extra, &pins, launch_failure()),
            Err(Error::Full)
        ));
        assert_eq!(fs::read(state.file()).unwrap(), bytes);

        for n in [1, 2, 3] {
            let scope = key(&format!("r{n:02}"));
            apply_reprobe(
                &facts,
                &scope,
                &pins,
                host_check(probe(&facts, &scope, 1, Outcome::Pass)),
            )
            .unwrap();
            if n != 1 {
                mark_exported(&facts, &scope, 2).unwrap();
            }
        }
        record_failure(&facts, &extra, &pins, launch_failure()).unwrap();
        let snapshot = read(&facts).unwrap();
        assert!(snapshot.overflow);
        assert_eq!(snapshot.scopes.len(), 32);
        assert!(snapshot.scopes.iter().any(|scope| scope.key == key("r00")));
        assert!(snapshot.scopes.iter().any(|scope| scope.key == key("r01")));
        assert!(!snapshot.scopes.iter().any(|scope| scope.key == key("r02")));
        assert!(snapshot.scopes.iter().any(|scope| scope.key == key("r03")));
        assert!(snapshot.scopes.iter().any(|scope| scope.key == extra));

        let recreated = key("r02");
        let revision = record_failure(&facts, &recreated, &pins, launch_failure()).unwrap();
        assert!(revision > 3);
        assert!(matches!(
            apply_reprobe(
                &facts,
                &recreated,
                &pins,
                host_check(probe(&facts, &recreated, 1, Outcome::Pass))
            ),
            Err(Error::Conflict)
        ));
        assert!(
            read(&facts)
                .unwrap()
                .scopes
                .iter()
                .find(|scope| scope.key == recreated)
                .unwrap()
                .rows[0]
                .open
        );
    }

    #[test]
    fn guard_record_evicts_exported_scope_at_byte_limit() {
        let state = State::new();
        let facts = state.facts();
        let pins = Pins {
            target: token(&"t".repeat(96)),
            cli_version: token(&"v".repeat(96)),
            ..pins()
        };
        let keys: Vec<_> = (0..MAX_SCOPES)
            .map(|n| key(&format!("{}{n:02}", "r".repeat(94))))
            .collect();
        let (incoming, existing) = keys.split_last().unwrap();
        for scope in existing {
            record_failure(&facts, scope, &pins, launch_failure()).unwrap();
        }
        'fill: for scope in existing {
            for reason in [
                FailureReason::HookSkipped,
                FailureReason::MissingCapability,
                FailureReason::PluginAbsent,
                FailureReason::Timeout,
            ] {
                let result = record_failure(
                    &facts,
                    scope,
                    &pins,
                    observation(FailureSource::HostCheck(reason), START),
                );
                if matches!(result, Err(Error::Full)) {
                    break 'fill;
                }
                result.unwrap();
            }
        }

        // The incoming scope would reach the scope limit without exceeding it.
        // Prove that it cannot fit in the byte budget before making room.
        let full = read(&facts).unwrap();
        assert!(full.overflow);
        assert_eq!(full.scopes.len() + 1, MAX_SCOPES);
        let bytes = fs::read(state.file()).unwrap();
        assert!(matches!(
            record_failure(&facts, incoming, &pins, launch_failure()),
            Err(Error::Full)
        ));
        assert_eq!(fs::read(state.file()).unwrap(), bytes);

        let first = &full.scopes[0];
        let mut revision = first.revision;
        for row in &first.rows {
            let pass = Probe {
                pins: pins.clone(),
                class: row.class,
                ..probe(&facts, &first.key, row.revision, Outcome::Pass)
            };
            revision = apply_reprobe(&facts, &first.key, &pins, host_check(pass)).unwrap();
        }
        mark_exported(&facts, &first.key, revision).unwrap();

        let revision = record_failure(&facts, incoming, &pins, launch_failure())
            .expect("the new failure should fit after byte-limit eviction");
        let snapshot = read(&facts).unwrap();
        let (added, retained) = snapshot.scopes.split_last().unwrap();
        assert_eq!(retained, &full.scopes[1..]);
        assert_eq!(&added.key, incoming);
        let [row] = added.rows.as_slice() else {
            panic!("expected one failure in the new scope");
        };
        assert!(row.open);
        assert_eq!(row.reason, FailureReason::FailedLaunch);
        assert_eq!(row.revision, revision);
    }

    #[test]
    fn guard_record_reserves_space_to_close_every_admitted_row() {
        let state = State::new();
        let facts = state.facts();
        let pins = Pins {
            target: token(&"t".repeat(96)),
            cli_version: token(&"v".repeat(96)),
            ..pins()
        };

        'scopes: for n in 0..32 {
            let key = key(&format!("{}{n:02}", "r".repeat(94)));
            for reason in [
                FailureReason::FailedLaunch,
                FailureReason::HookUntrusted,
                FailureReason::MissingCapability,
                FailureReason::PluginWrongDigest,
                FailureReason::Timeout,
            ] {
                match record_failure(
                    &facts,
                    &key,
                    &pins,
                    observation(FailureSource::HostCheck(reason), START),
                ) {
                    Ok(_) => {}
                    Err(Error::Full) => break 'scopes,
                    Err(error) => panic!("{error:?}"),
                }
            }
        }
        let admitted = read(&facts).unwrap();
        assert!(!admitted.scopes.is_empty());
        for scope in admitted.scopes {
            for row in scope.rows {
                let pass = Probe {
                    pins: pins.clone(),
                    class: row.class,
                    utc_ms: u64::MAX,
                    ..probe(&facts, &scope.key, row.revision, Outcome::Pass)
                };
                apply_reprobe(&facts, &scope.key, &pins, host_check(pass)).unwrap();
            }
        }
        let closed = read(&facts).unwrap();
        assert!(closed.overflow);
        assert!(closed.scopes.iter().all(Scope::closed));
    }

    #[test]
    fn guard_record_binds_host_receipts_to_their_scope() {
        let state = State::new();
        let facts = state.facts();
        let pins = pins();
        let first = key("r1");
        let second = key("r2");
        for key in [&first, &second] {
            record_failure(&facts, key, &pins, launch_failure()).unwrap();
        }
        let pass = probe(&facts, &first, 1, Outcome::Pass);
        let check = host_check(pass);
        apply_reprobe(&facts, &first, &pins, check.clone()).unwrap();
        let before = fs::read(state.file()).unwrap();
        assert!(matches!(
            apply_reprobe(&facts, &second, &pins, check),
            Err(Error::Conflict)
        ));
        assert_eq!(fs::read(state.file()).unwrap(), before);

        for (field, replacement) in [
            ("host_id", json!("host-b")),
            ("account_id", json!("account-b")),
            ("key", json!(second)),
            (
                "pins",
                json!(Pins {
                    target: token("other-target"),
                    ..pins
                }),
            ),
        ] {
            state.install(&before);
            state.edit(|record| record["scopes"][0]["rows"][0]["closure"][field] = replacement);
            assert!(matches!(read(&facts), Err(Error::Corrupt)), "{field}");
        }
    }

    fn later() -> std::time::Instant {
        std::time::Instant::now() + Duration::from_secs(60)
    }

    #[test]
    fn guard_record_cutoff_gate_before_rename_keeps_old_snapshot() {
        use super::{Phase, seam};
        let state = State::new();
        let (facts, key, pins) = (state.facts(), key("r1"), pins());
        record_failure(&facts, &key, &pins, launch_failure()).unwrap();
        let old = fs::read(state.file()).unwrap();
        for phase in [Phase::Save, Phase::Stage, Phase::Rename] {
            let armed = seam::arm(phase);
            let result = record_failure_until(&facts, &key, &pins, launch_failure(), later());
            assert!(matches!(result, Err(Error::Deadline)), "{result:?}");
            assert_eq!(seam::reached().last(), Some(&phase));
            drop(armed);
            assert_eq!(fs::read(state.file()).unwrap(), old, "{phase:?}");
            assert_eq!(fs::read_dir(state.dir()).unwrap().count(), 1, "{phase:?}");
        }
        assert_eq!(
            record_failure_until(&facts, &key, &pins, launch_failure(), later()).unwrap(),
            2
        );
    }

    #[test]
    fn guard_record_cutoff_gate_before_overflow_latch() {
        use super::{Phase, seam};
        let state = State::new();
        let (facts, pins) = (state.facts(), pins());
        for n in 0..32 {
            record_failure(&facts, &key(&format!("r{n:02}")), &pins, launch_failure()).unwrap();
        }
        let full = fs::read(state.file()).unwrap();
        let extra = key("r32");
        let armed = seam::arm(Phase::Latch);
        let result = record_failure_until(&facts, &extra, &pins, launch_failure(), later());
        assert!(matches!(result, Err(Error::Deadline)), "{result:?}");
        assert_eq!(seam::reached(), [Phase::Latch]);
        drop(armed);
        assert_eq!(fs::read(state.file()).unwrap(), full);
        assert!(!read(&facts).unwrap().overflow);
        assert_eq!(fs::read_dir(state.dir()).unwrap().count(), 1);
        assert!(matches!(
            record_failure_until(&facts, &extra, &pins, launch_failure(), later()),
            Err(Error::Full)
        ));
        assert!(read(&facts).unwrap().overflow);
    }

    #[test]
    fn guard_record_expiry_after_rename_is_not_retried() {
        use super::{Phase, seam};
        for (revision, phase) in [(1, Phase::SyncDirectory), (3, Phase::SyncRoot)] {
            let state = State::new();
            let (facts, key, pins) = (state.facts(), key("r1"), pins());
            if revision > 1 {
                record_failure(&facts, &key, &pins, launch_failure()).unwrap();
                record_failure(&facts, &key, &pins, launch_failure()).unwrap();
            }
            let armed = seam::arm(phase);
            let result = record_failure_until(&facts, &key, &pins, launch_failure(), later());
            assert!(
                matches!(&result, Err(Error::Durability(error))
                    if error.kind() == std::io::ErrorKind::TimedOut),
                "{phase:?}: {result:?}"
            );
            let reached = seam::reached();
            drop(armed);
            let renames = reached.iter().filter(|seen| **seen == Phase::Rename);
            assert_eq!(renames.count(), 1, "{reached:?}");
            assert_eq!(reached.last(), Some(&phase), "{reached:?}");
            // The published snapshot stays: no rollback and no second count.
            let snapshot = read(&facts).unwrap();
            assert_eq!(snapshot.scopes[0].revision, revision, "{phase:?}");
            assert_eq!(u64::from(snapshot.scopes[0].rows[0].count), revision);
            assert_eq!(fs::read_dir(state.dir()).unwrap().count(), 1, "{phase:?}");
            assert_eq!(
                record_failure_until(&facts, &key, &pins, launch_failure(), later()).unwrap(),
                revision + 1
            );
        }
    }

    #[test]
    fn guard_record_fixtures_are_consumed() {
        assert_eq!(
            digest::sha256(RECORDS.as_bytes()),
            "66a17615a9a9a884ac8685c34980e2a64c4e6c4ea6b0d7fa3c3d633d3c01f4bd"
        );
        assert_eq!(
            digest::sha256(README.as_bytes()),
            "ce80a65424eae7b9d6339f231e8faa62c213d86a598966a67e0668780b90135c"
        );
        let fixture: Fixture = serde_json::from_str(RECORDS).unwrap();
        assert!(!fixture.cases.is_empty());
        for case in &fixture.cases {
            run_fixture_case(&fixture, case);
        }
    }

    #[test]
    fn guard_record_fixture_runner_checks_return_values() {
        let mut fixture: Fixture = serde_json::from_str(RECORDS).unwrap();
        for name in ["read-canonical", "create"] {
            let index = fixture
                .cases
                .iter()
                .position(|case| case.name == name)
                .unwrap();
            let case = &mut fixture.cases[index];
            match case.operation {
                Operation::Read => case.snapshot = Some(Snapshot::default()),
                _ => case.revision = Some(99),
            }
            assert!(
                std::panic::catch_unwind(|| run_fixture_case(&fixture, &fixture.cases[index]))
                    .is_err(),
                "{name}"
            );
        }
    }

    #[derive(Deserialize)]
    struct Fixture {
        host_id: String,
        account_id: String,
        pins: Pins,
        key: ScopeKey,
        cases: Vec<Case>,
    }
    #[derive(Deserialize)]
    struct Case {
        name: String,
        starting: Option<String>,
        operation: Operation,
        result: String,
        ending: Option<String>,
        snapshot: Option<Snapshot>,
        revision: Option<u64>,
    }
    #[derive(Clone, Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    enum Operation {
        Read,
        RecordFailure { observation: Observation },
        ApplyReprobe { check: Probe },
        RecordReprobe { reprobe: Reprobe },
        MarkExported { revision: u64 },
    }

    fn run_fixture_case(fixture: &Fixture, case: &Case) {
        let state = State::new();
        if let Some(starting) = &case.starting {
            state.install(starting.as_bytes());
        }
        let facts = Facts {
            host_id: token(&fixture.host_id),
            account_id: token(&fixture.account_id),
            ..state.facts()
        };
        let result = match case.operation.clone() {
            Operation::Read => read(&facts).map(|snapshot| (Some(snapshot), None)),
            Operation::RecordFailure { observation } => {
                record_failure(&facts, &fixture.key, &fixture.pins, observation)
                    .map(|revision| (None, Some(revision)))
            }
            Operation::ApplyReprobe { check } => {
                apply_reprobe(&facts, &fixture.key, &fixture.pins, host_check(check))
                    .map(|revision| (None, Some(revision)))
            }
            Operation::RecordReprobe { reprobe } => {
                record_reprobe(&facts, &fixture.key, &fixture.pins, reprobe)
                    .map(|revision| (None, Some(revision)))
            }
            Operation::MarkExported { revision } => {
                mark_exported(&facts, &fixture.key, revision).map(|revision| (None, Some(revision)))
            }
        };
        let actual = match result {
            Ok((snapshot, revision)) => {
                assert_eq!(snapshot, case.snapshot, "{}", case.name);
                assert_eq!(revision, case.revision, "{}", case.name);
                "ok"
            }
            Err(Error::Corrupt) => "corrupt",
            Err(Error::Conflict) => "conflict",
            Err(ref other) => panic!("{}: {other:?}", case.name),
        };
        assert_eq!(actual, case.result, "{}", case.name);
        let actual = match fs::read(state.file()) {
            Ok(bytes) => Some(String::from_utf8(bytes).unwrap()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => panic!("{}: {error:?}", case.name),
        };
        assert_eq!(actual, case.ending, "{}", case.name);
    }
}

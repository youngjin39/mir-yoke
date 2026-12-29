use super::{Conversion, ConversionOperation, convert::MAX_BYTES, plan_conversion};
use crate::adoption_fs::{self, Parent, StagedFile};
use crate::digest::sha256;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;

#[derive(Debug)]
pub struct ApplyError {
    pub applied: usize,
    pub operation: Option<usize>,
    pub cause: io::Error,
}

/// Apply a planned conversion in order. A plan made only of writes is proven whole before its
/// first write, so a stale pre-image then fails with nothing applied and no operation index;
/// any other plan keeps the prefix completed before an error.
pub fn apply_conversion(target: &Path, conversion: &Conversion) -> Result<usize, ApplyError> {
    // Resolve the named target once; the rooted walk rejects every link below it.
    let root = std::fs::canonicalize(target).map_err(|cause| ApplyError {
        applied: 0,
        operation: None,
        cause,
    })?;
    if conversion.state != "convertible" {
        return Err(ApplyError {
            applied: 0,
            operation: None,
            cause: io::Error::other("expected a convertible plan"),
        });
    }
    // A plan of writes only is proved whole before its first write, so a stale pre-image leaves
    // the tree as it was; a plan with other operations keeps the prefix completed before it.
    if conversion
        .operations
        .iter()
        .all(|operation| operation.op == "write")
    {
        for (index, operation) in conversion.operations.iter().enumerate() {
            // A write chained on an earlier write to its path is proven against that write's
            // bytes, which are not on disk yet; the earlier write is proven against the disk.
            let earlier = conversion.operations[..index]
                .iter()
                .rfind(|earlier| earlier.path == operation.path);
            let proven = match earlier {
                Some(earlier) if earlier.op == "write" => {
                    if earlier.sha256.is_some() && earlier.sha256 == operation.preimage {
                        Ok(())
                    } else {
                        Err(io::Error::other("write pre-image changed"))
                    }
                }
                _ => adoption_fs::parent(&root, &root.join(operation.path))
                    .and_then(|pinned| prove_write(&pinned, operation))
                    .map(|_| ()),
            };
            proven.map_err(|cause| ApplyError {
                applied: 0,
                operation: None,
                cause: io::Error::other(format!("{}: {cause}", operation.path)),
            })?;
        }
    }
    for (index, operation) in conversion.operations.iter().enumerate() {
        apply_operation(&root, operation).map_err(|cause| ApplyError {
            applied: index,
            operation: Some(index),
            cause,
        })?;
    }
    let applied = conversion.operations.len();
    if !plan_conversion(&root).is_some_and(|plan| plan.state == "converted") {
        return Err(ApplyError {
            applied,
            operation: None,
            cause: io::Error::other("final plan is not converted"),
        });
    }
    Ok(applied)
}

fn apply_operation(root: &Path, operation: &ConversionOperation) -> io::Result<()> {
    let path = root.join(operation.path);
    let pinned = match adoption_fs::parent(root, &path) {
        Ok(parent) => parent,
        Err(error)
            if error.kind() == ErrorKind::NotFound
                && matches!(operation.op, "delete" | "prune") =>
        {
            return Ok(());
        }
        Err(error) => {
            return Err(io::Error::other(format!(
                "cannot prove operation parent: {error}"
            )));
        }
    };
    match operation.op {
        "mkdir" => {
            let exists = prove_mkdir(&pinned)?;
            pinned.verify_parent(root, &path)?;
            if exists {
                return Ok(());
            }
            match adoption_fs::mkdir(root, &path, 0o755) {
                Err(error) if error.kind() == ErrorKind::AlreadyExists && prove_mkdir(&pinned)? => {
                    pinned.verify_parent(root, &path)
                }
                result => result,
            }
        }
        "write" => write(root, &path, &pinned, operation),
        "delete" => {
            let Some((file, digest)) = read_target(&pinned)? else {
                return Ok(());
            };
            if Some(&digest) != operation.sha256.as_ref() {
                return Err(io::Error::other("file digest changed"));
            }
            pinned.verify_parent(root, &path)?;
            verify_file(&pinned, &file)?;
            pinned.unlink(&pinned.name, false)
        }
        "prune" => {
            let identity = match pinned.object_identity(true) {
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
                result => {
                    result?.ok_or_else(|| io::Error::other("prune target must be a directory"))?
                }
            };
            if !pinned.directory_empty()? {
                return Err(io::Error::other("prune target is not empty"));
            }
            pinned.verify_parent(root, &path)?;
            if pinned.object_identity(true)? != Some(identity) {
                return Err(io::Error::other("prune target changed"));
            }
            pinned.unlink(&pinned.name, true)
        }
        _ => Err(io::Error::other("unknown conversion operation")),
    }
}

fn prove_mkdir(pinned: &Parent) -> io::Result<bool> {
    match pinned.object_identity(true) {
        Ok(Some(_)) => Ok(true),
        Ok(None) => Err(io::Error::other("mkdir target must be a directory")),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn read_target(pinned: &Parent) -> io::Result<Option<(File, String)>> {
    Ok(read_bytes(pinned)?.map(|(file, bytes)| (file, sha256(&bytes))))
}

/// The regular file at the pinned name with its bytes, `None` when nothing is there.
pub(super) fn read_bytes(pinned: &Parent) -> io::Result<Option<(File, Vec<u8>)>> {
    match pinned.object_identity(false) {
        Ok(Some(_)) => {}
        Ok(None) => return Err(io::Error::other("operation target must be a regular file")),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    let file = pinned.open_file()?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || adoption_fs::reparse(&metadata) {
        return Err(io::Error::other("operation target must be a regular file"));
    }
    let mut bytes = Vec::new();
    (&file).take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::Error::other("operation target is too large"));
    }
    verify_file(pinned, &file)?;
    Ok(Some((file, bytes)))
}

pub(super) fn verify_file(pinned: &Parent, file: &File) -> io::Result<()> {
    if !adoption_fs::owns_file(pinned, &pinned.name, file) {
        return Err(io::Error::other(
            "operation target changed while being read",
        ));
    }
    Ok(())
}

enum WriteProof {
    Done,
    Replace(Option<File>),
}

fn prove_write(pinned: &Parent, operation: &ConversionOperation) -> io::Result<WriteProof> {
    let current = read_target(pinned)?;
    let digest = current.as_ref().map(|(_, digest)| digest);
    if digest.is_some() && digest == operation.sha256.as_ref() {
        return Ok(WriteProof::Done);
    }
    if digest != operation.preimage.as_ref() {
        return Err(io::Error::other("write pre-image changed"));
    }
    Ok(WriteProof::Replace(current.map(|(file, _)| file)))
}

fn write(
    root: &Path,
    path: &Path,
    pinned: &Parent,
    operation: &ConversionOperation,
) -> io::Result<()> {
    let bytes = operation
        .bytes
        .as_deref()
        .ok_or_else(|| io::Error::other("missing write payload"))?;
    if matches!(prove_write(pinned, operation)?, WriteProof::Done) {
        return pinned.verify_parent(root, path);
    }

    // Stage beside the destination, without creating parents or replacing an existing temporary.
    let temporary = path.with_file_name(format!(".mir-init-{}.tmp", std::process::id()));
    let mut staged = StagedFile::create_with_parent_check(root, &temporary, true, |_| {
        pinned.verify_parent(root, path)
    })?;
    let result = (|| {
        staged.file.write_all(bytes)?;
        staged.file.sync_all()?;
        match prove_write(pinned, operation)? {
            WriteProof::Done => pinned.verify_parent(root, path),
            WriteProof::Replace(current) => {
                if let Some(file) = &current {
                    staged
                        .file
                        .set_permissions(file.metadata()?.permissions())?;
                } else {
                    adoption_fs::set_mode(&staged.file, 0o644)?;
                }
                pinned.verify_parent(root, path)?;
                if let Some(file) = &current {
                    verify_file(pinned, file)?;
                } else {
                    match pinned.object_identity(false) {
                        Err(error) if error.kind() == ErrorKind::NotFound => {}
                        _ => return Err(io::Error::other("write target is no longer absent")),
                    }
                }
                staged.publish(root, path).map(|_| ())
            }
        }
    })();
    // Publication disarms cleanup. On a stopped write, remove only our staged file.
    match (result, staged.remove()) {
        (Err(error), Err(cleanup)) => Err(io::Error::other(format!("{error}; cleanup: {cleanup}"))),
        (Ok(()), cleanup) => cleanup,
        (Err(error), Ok(())) => Err(error),
    }
}

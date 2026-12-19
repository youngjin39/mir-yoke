//! Daily sync uses the project's declaration. Fleet sync also requires an independent match.
use crate::adoption_fs::{Parent, owns_file, parent};
use std::{
    borrow::Cow,
    fs::File,
    io::{self, Read, Seek},
    path::Path,
};

const PROFILE: &str = ".mir/repo-profile.toml";
pub(crate) const TEMPLATE: &str = "your-harness";

#[derive(Debug, PartialEq, Eq)]
pub struct Family(String);

impl Family {
    /// Pure decoding for fixtures. For a live root use `admit` and then `Admission::verify`.
    pub fn decode(expected: &str, bytes: &[u8]) -> io::Result<Self> {
        Self::parse(bytes)?
            .filter(|family| family.document_source() == expected)
            .ok_or_else(invalid)
    }

    fn parse(bytes: &[u8]) -> io::Result<Option<Self>> {
        let text = std::str::from_utf8(bytes).map_err(|_| invalid())?;
        // Parse the whole document to reject duplicate keys and broken unrelated sections.
        let profile: toml::Table = toml::from_str(text).map_err(|_| invalid())?;
        let Some(repo) = profile.get("repo") else {
            return Ok(None);
        };
        let Some(slug) = repo.as_table().ok_or_else(invalid)?.get("slug") else {
            return Ok(None);
        };
        let slug = slug.as_str().ok_or_else(invalid)?;
        if !valid_slug(slug) {
            return Err(invalid());
        }
        Ok(Some(Self(slug.to_owned())))
    }

    pub fn owner(&self) -> String {
        format!("family:{}", self.0)
    }

    pub fn document_source(&self) -> &str {
        &self.0
    }
}

// Keep the project grammar in sync with bootstrap_adoption.
pub(crate) fn valid_slug(slug: &str) -> bool {
    !matches!(slug, "unknown" | TEMPLATE | "template" | "placeholder") && slug_syntax(slug)
}

// Archive labels share the syntax but not the reserved project names.
pub(crate) fn slug_syntax(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 64
        && slug.bytes().enumerate().all(|(i, b)| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || (i > 0 && b"_-".contains(&b))
        })
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid profile identity")
}

/// Keep each object pinned until the caller is ready to register.
pub struct Admission<'a> {
    root: Cow<'a, Path>,
    project: Parent,
    profile: Parent,
    file: File,
    bytes: Vec<u8>,
    family: Family,
}

pub fn admit<'a>(root: &'a Path, expected: &str) -> io::Result<Admission<'a>> {
    load(crate::adoption_fs::resolve_ancestors(root), Some(expected))?.ok_or_else(invalid)
}

pub(crate) fn admit_resolved<'a>(root: &'a Path, expected: &str) -> io::Result<Admission<'a>> {
    load(Cow::Borrowed(root), Some(expected))?.ok_or_else(invalid)
}

pub(crate) fn declared(root: &Path) -> io::Result<Option<Family>> {
    load(Cow::Borrowed(root), None)?
        .map(Admission::verify)
        .transpose()
}

fn load<'a>(root: Cow<'a, Path>, expected: Option<&str>) -> io::Result<Option<Admission<'a>>> {
    // Only the initial lookup can establish absence. A later disappearance is unsafe.
    let lookup = || -> io::Result<_> {
        let project = parent(&root, &root.join(".mir"))?;
        let profile = parent(&root, &root.join(PROFILE))?;
        let identity = profile.identity()?.ok_or_else(changed)?;
        Ok((project, profile, identity))
    };
    let (project, profile, identity) = match lookup() {
        Err(e) if expected.is_none() && e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let mut file = profile.open_file()?;
    if profile.identity()? != Some(identity) || !owns_file(&profile, &profile.name, &file) {
        return Err(changed());
    }
    let bytes = read_profile(&mut file)?;
    let family = match expected {
        Some(slug) => Family::decode(slug, &bytes)?,
        None => match Family::parse(&bytes)? {
            Some(family) => family,
            None => return Ok(None),
        },
    };
    let admission = Admission {
        root,
        project,
        profile,
        file,
        bytes,
        family,
    };
    admission.check_path()?;
    Ok(Some(admission))
}

impl Admission<'_> {
    fn check_path(&self) -> io::Result<()> {
        self.project
            .verify_parent(&self.root, &self.root.join(".mir"))?;
        self.profile
            .verify_parent(&self.root, &self.root.join(PROFILE))?;
        if !owns_file(&self.profile, &self.profile.name, &self.file) {
            return Err(changed());
        }
        Ok(())
    }

    /// Check immediately before use. This cannot prevent later filesystem mutations.
    pub fn verify(mut self) -> io::Result<Family> {
        self.file.rewind()?;
        if read_profile(&mut self.file)? != self.bytes {
            return Err(changed());
        }
        self.check_path()?;
        Ok(self.family)
    }
}

fn changed() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "unsafe or changed profile")
}

fn read_profile(file: &mut File) -> io::Result<Vec<u8>> {
    let metadata = file.metadata()?;
    if !metadata.is_file() || !single_link(file)? {
        return Err(changed());
    }
    let mut bytes = Vec::new();
    file.take(metadata.len().saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 != metadata.len() || !single_link(file)? {
        return Err(changed());
    }
    Ok(bytes)
}

#[cfg(unix)]
fn single_link(file: &File) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    Ok(file.metadata()?.nlink() == 1)
}

#[cfg(windows)]
fn single_link(file: &File) -> io::Result<bool> {
    crate::adoption_fs::single_link(file)
}

#[cfg(test)]
mod tests {
    use super::Family;

    #[test]
    fn slug_boundaries_and_invalid_utf8() {
        let decode = |slug: &str| Family::decode(slug, format!("[repo]\nslug='{slug}'").as_bytes());
        let limit = format!("1_{}", "a".repeat(62));
        assert_eq!(decode(&limit).unwrap().document_source(), limit);
        assert!(decode(&format!("{limit}b")).is_err());
        assert!(Family::decode("hub", b"[repo]\nslug='hub'\n#\xff").is_err());
    }
}

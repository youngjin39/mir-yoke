//! Archive identity comes only from an independently expected project and its profile.
use crate::adoption_fs::{Parent, owns_file, parent};
use std::{
    fs::File,
    io::{self, Read, Seek},
    path::Path,
};

const PROFILE: &str = ".mir/repo-profile.toml";

#[derive(Debug, PartialEq, Eq)]
pub struct Family(String);

impl Family {
    /// Pure decoding for fixtures. For a live root use `admit` and then `Admission::verify`.
    pub fn decode(expected: &str, bytes: &[u8]) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid profile identity");
        let text = std::str::from_utf8(bytes).map_err(|_| invalid())?;
        // Parse the whole document to reject duplicate keys and broken unrelated sections.
        let profile: toml::Table = toml::from_str(text).map_err(|_| invalid())?;
        let slug = profile
            .get("repo")
            .and_then(|repo| repo.get("slug"))
            .and_then(toml::Value::as_str)
            .ok_or_else(invalid)?;
        // Keep the project grammar in sync with bootstrap_adoption.
        if slug != expected
            || matches!(
                slug,
                "" | "unknown" | "your-harness" | "template" | "placeholder"
            )
            || slug.len() > 64
            || !slug.bytes().enumerate().all(|(i, b)| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || (i > 0 && b"_-".contains(&b))
            })
        {
            return Err(invalid());
        }
        Ok(Self(slug.to_owned()))
    }

    pub fn owner(&self) -> String {
        format!("family:{}", self.0)
    }

    pub fn document_source(&self) -> &str {
        &self.0
    }
}

/// Keep each object pinned until the caller is ready to register.
pub struct Admission<'a> {
    root: &'a Path,
    project: Parent,
    profile: Parent,
    file: File,
    bytes: Vec<u8>,
    family: Family,
}

pub fn admit<'a>(root: &'a Path, expected: &str) -> io::Result<Admission<'a>> {
    let project = parent(root, &root.join(".mir"))?;
    let profile = parent(root, &root.join(PROFILE))?;
    let identity = profile.identity()?.ok_or_else(changed)?;
    let mut file = profile.open_file()?;
    if profile.identity()? != Some(identity) || !owns_file(&profile, &profile.name, &file) {
        return Err(changed());
    }
    let bytes = read_profile(&mut file)?;
    let family = Family::decode(expected, &bytes)?;
    let admission = Admission {
        root,
        project,
        profile,
        file,
        bytes,
        family,
    };
    admission.check_path()?;
    Ok(admission)
}

impl Admission<'_> {
    fn check_path(&self) -> io::Result<()> {
        self.project
            .verify_parent(self.root, &self.root.join(".mir"))?;
        self.profile
            .verify_parent(self.root, &self.root.join(PROFILE))?;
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

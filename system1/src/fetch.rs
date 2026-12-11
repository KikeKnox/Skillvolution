//! The pinned model and its verified download. The engine loads only a directory that passed
//! `verify`, never the Hugging Face cache.

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::copy,
    path::{Path, PathBuf},
};

/// A model at one exact commit, with the SHA-256 of each file it needs.
pub struct ModelPin {
    pub repo: &'static str,
    pub revision: &'static str,
    pub files: &'static [(&'static str, &'static str)],
}

impl ModelPin {
    /// `repo@revision`: the name of its directory and the base of its cache file name.
    pub fn id(&self) -> String {
        format!("{}@{}", self.repo, self.revision)
    }

    pub fn dir(&self, models_dir: &Path) -> PathBuf {
        models_dir.join(self.id())
    }
}

pub const MODEL: ModelPin = ModelPin {
    repo: crate::paths::MODEL_REPO,
    revision: crate::paths::MODEL_REVISION,
    files: &[
        (
            "config.json",
            "de948b0bdc6f356afad7a84b276d8dd7e7fe10fb9add1bb5e610621c28e41ebc",
        ),
        (
            "tokenizer.json",
            "4f2842d568e2724370aec203652a42ac783c7937f8347a1a2cc7506d71f1582f",
        ),
        (
            "model.safetensors",
            "f3ea88b230492811046145513710e76b4cc8c2ad49e8708da0e7247e548903be",
        ),
    ],
};

/// Checks that every file of `pin` is in `dir` with the pinned SHA-256.
pub fn verify(pin: &ModelPin, dir: &Path) -> Result<()> {
    for (name, expected) in pin.files {
        let path = dir.join(name);
        let mut file = fs::File::open(&path).with_context(|| path.display().to_string())?;
        let mut hasher = Sha256::new();
        copy(&mut file, &mut hasher)?;
        let actual = format!("{:x}", hasher.finalize());
        if actual != *expected {
            bail!("{name} has SHA-256 {actual}, expected {expected}");
        }
    }
    Ok(())
}

/// Puts a verified copy of `pin` in `pin.dir(models_dir)`, taking the files from `from` or,
/// without it, downloading them. Anything that fails verification is deleted, never kept.
pub fn fetch(pin: &ModelPin, models_dir: &Path, from: Option<&Path>) -> Result<PathBuf> {
    let dest = pin.dir(models_dir);
    if verify(pin, &dest).is_ok() {
        return Ok(dest);
    }
    let staging = PathBuf::from(format!("{}.partial", dest.display()));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging)?;
    let result = stage(pin, &staging, from).and_then(|()| install(&staging, &dest));
    // After a success `staging` is gone (renamed), so this only cleans up a failure.
    let _ = fs::remove_dir_all(&staging);
    result.map(|()| dest)
}

fn stage(pin: &ModelPin, staging: &Path, from: Option<&Path>) -> Result<()> {
    let download = match from {
        Some(_) => None,
        None => Some(download_api(pin, &staging.join(".hf-cache"))?),
    };
    for (name, _) in pin.files {
        let source = match (&download, from) {
            (Some(api), _) => api
                .get(name)
                .with_context(|| format!("downloading {name} from {}", pin.repo))?,
            (None, Some(dir)) => dir.join(name),
            (None, None) => unreachable!("a download api exists whenever there is no `from`"),
        };
        fs::copy(&source, staging.join(name))
            .with_context(|| format!("copying {}", source.display()))?;
    }
    // The download cache sits inside `staging`; it must not travel to the final directory.
    let _ = fs::remove_dir_all(staging.join(".hf-cache"));
    verify(pin, staging)
}

fn download_api(pin: &ModelPin, cache: &Path) -> Result<hf_hub::api::sync::ApiRepo> {
    let api = hf_hub::api::sync::ApiBuilder::new()
        .with_cache_dir(cache.to_path_buf())
        .build()?;
    Ok(api.repo(hf_hub::Repo::with_revision(
        pin.repo.into(),
        hf_hub::RepoType::Model,
        pin.revision.into(),
    )))
}

/// Moves the verified files to their final directory, replacing a previous invalid one.
fn install(staging: &Path, dest: &Path) -> Result<()> {
    let _ = fs::remove_dir_all(dest);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(staging, dest).with_context(|| dest.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    // sha256("hello")
    const HELLO: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
    const PIN: ModelPin = ModelPin {
        repo: "org/tiny",
        revision: "abc",
        files: &[("a.txt", HELLO)],
    };

    fn source_with(content: &str) -> TempDir {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("a.txt"), content).unwrap();
        dir
    }

    #[test]
    fn a_file_with_the_right_sha_is_installed_from_a_directory() {
        let (source, home) = (source_with("hello"), TempDir::new().unwrap());
        let dir = fetch(&PIN, home.path(), Some(source.path())).unwrap();
        assert_eq!(dir, home.path().join("org/tiny@abc"));
        verify(&PIN, &dir).unwrap();
    }

    #[test]
    fn a_file_with_the_wrong_sha_is_rejected_and_removed() {
        let (source, home) = (source_with("hellO"), TempDir::new().unwrap());
        let err = fetch(&PIN, home.path(), Some(source.path())).unwrap_err();
        assert!(err.to_string().contains("a.txt"), "{err}");
        assert!(!home.path().join("org/tiny@abc").exists());
        assert!(!home.path().join("org/tiny@abc.partial").exists());
    }

    #[test]
    fn a_tampered_install_is_replaced_by_a_fresh_verified_one() {
        let (source, home) = (source_with("hello"), TempDir::new().unwrap());
        let dir = fetch(&PIN, home.path(), Some(source.path())).unwrap();
        fs::write(dir.join("a.txt"), "tampered").unwrap();
        assert!(verify(&PIN, &dir).is_err());
        fetch(&PIN, home.path(), Some(source.path())).unwrap();
        verify(&PIN, &dir).unwrap();
    }

    #[test]
    fn the_pinned_model_matches_what_doctor_looks_for() {
        let names: Vec<&str> = MODEL.files.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, crate::paths::MODEL_FILES);
        let models = std::path::Path::new("m");
        assert_eq!(MODEL.dir(models), crate::paths::model_dir(models));
    }
}

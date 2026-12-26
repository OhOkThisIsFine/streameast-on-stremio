//! Publish test workers using the installer's content-addressed layout.
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

const PREFIX: &str = concat!("streameast-", env!("CARGO_CRATE_NAME"), "-");

pub struct Staging {
    pub root: PathBuf,
}

impl Staging {
    pub fn new() -> io::Result<Self> {
        let root = env::temp_dir().join(format!("{PREFIX}{:x}", rand::random::<u128>()));
        fs::create_dir(&root)?;
        let site = Self { root };
        fs::create_dir(site.root.join("releases"))?;
        Ok(site)
    }

    pub fn stage(&self, source: impl AsRef<Path>, marker: &str) -> io::Result<String> {
        // An inert trailer changes the digest without modifying Cargo's executable.
        let tmp = self.root.join("candidate.exe");
        fs::copy(source, &tmp)?;
        if !marker.is_empty() {
            fs::OpenOptions::new()
                .append(true)
                .open(&tmp)?
                .write_all(marker.as_bytes())?;
        }
        let mut hash = Sha256::new();
        io::copy(&mut fs::File::open(&tmp)?, &mut hash)?;
        let key = format!("{:x}", hash.finalize());
        let dir = self.root.join("releases").join(&key);
        fs::create_dir(&dir)?;
        fs::rename(tmp, dir.join("streameast.exe"))?;
        Ok(key)
    }

    pub fn select(&self, release: &str) -> io::Result<()> {
        fs::write(self.root.join("current.txt"), release)
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if self.root.parent() == Some(env::temp_dir().as_path())
            && self
                .root
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(PREFIX))
        {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

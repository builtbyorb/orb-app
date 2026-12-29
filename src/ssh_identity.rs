use ssh_key::{Algorithm, LineEnding, PrivateKey, rand_core::OsRng};
use std::{
    io::{self, Write},
    path::Path,
};

pub fn load_public_key(path: &Path) -> ssh_key::Result<Option<String>> {
    match PrivateKey::read_openssh_file(path) {
        Ok(key) => public_key(&key).map(Some),
        Err(ssh_key::Error::Io(io::ErrorKind::NotFound)) => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn ensure_public_key(path: &Path) -> ssh_key::Result<String> {
    if let Some(value) = load_public_key(path)? {
        return Ok(value);
    }

    let mut key = PrivateKey::random(&mut OsRng, Algorithm::Ed25519)?;
    key.set_comment("orb-android");
    let value = public_key(&key)?;
    let contents = key.to_openssh(LineEnding::LF)?;

    // NamedTempFile creates a mode-0600 file. Move it into place only after
    // the complete private key has been written, without replacing any key.
    let parent = path
        .parent()
        .ok_or(io::ErrorKind::InvalidInput)
        .map_err(ssh_key::Error::Io)?;
    let mut staged = tempfile::Builder::new()
        .prefix(".orb-ssh-")
        .tempfile_in(parent)?;
    staged.write_all(contents.as_bytes())?;
    staged.as_file().sync_all()?;
    match staged.persist_noclobber(path) {
        Ok(_) => Ok(value),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            load_public_key(path)?.ok_or(ssh_key::Error::Io(io::ErrorKind::NotFound))
        }
        Err(error) => Err(error.error.into()),
    }
}

fn public_key(key: &PrivateKey) -> ssh_key::Result<String> {
    if key.algorithm() != Algorithm::Ed25519 || key.is_encrypted() {
        return Err(ssh_key::Error::AlgorithmUnknown);
    }
    key.public_key().to_openssh()
}

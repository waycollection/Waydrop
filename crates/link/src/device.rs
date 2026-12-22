//! Who a device is, and which others it trusts.

use serde::{Deserialize, Serialize};
use std::{fs, io, path::Path};

/// A device's public key: what it's known by, whatever its name or address.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Key(pub [u8; 32]);

impl From<Key> for String {
    fn from(key: Key) -> String {
        key.0.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

impl TryFrom<String> for Key {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        let mut key = [0; 32];
        if text.len() != 64 || !text.is_ascii() {
            return Err("a key has 64 hexadecimal digits");
        }
        for (at, byte) in key.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[at * 2..at * 2 + 2], 16).map_err(|_| "a key is hexadecimal")?;
        }
        Ok(Key(key))
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}…", &String::from(*self)[..8])
    }
}

/// Which picture a device gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Phone,
    Laptop,
    Desktop,
}

/// Another device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub key: Key,
    pub name: String,
    pub kind: Kind,
}

/// This device's own keys. The private one never leaves it.
pub struct Identity {
    pub(crate) private: [u8; 32],
    pub key: Key,
}

impl Identity {
    /// The identity kept at `path`, made the first time.
    pub fn kept_at(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(kept) => {
                let kept: [u8; 64] = kept
                    .try_into()
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "the file with this device's keys is damaged"))?;
                let (private, public) = kept.split_at(32);
                Ok(Identity { private: private.try_into().unwrap(), key: Key(public.try_into().unwrap()) })
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let made = Self::new();
                write_private(path, &[made.private, made.key.0].concat())?;
                Ok(made)
            }
            Err(error) => Err(error),
        }
    }

    /// One that isn't kept.
    pub fn new() -> Self {
        let keys = crate::channel::noise().generate_keypair().expect("the system gives random numbers");
        Identity { private: keys.private.try_into().unwrap(), key: Key(keys.public.try_into().unwrap()) }
    }
}

impl Default for Identity {
    fn default() -> Self {
        Self::new()
    }
}

/// The devices this one is paired with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paired(pub Vec<Device>);

impl Paired {
    pub fn kept_at(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(kept) => Ok(serde_json::from_slice(&kept)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub fn keep_at(&self, path: &Path) -> io::Result<()> {
        write_private(path, &serde_json::to_vec_pretty(self)?)
    }

    pub fn find(&self, key: &Key) -> Option<&Device> {
        self.0.iter().find(|device| device.key == *key)
    }

    /// Adds it, or takes over its new name.
    pub fn add(&mut self, device: Device) {
        self.0.retain(|known| known.key != device.key);
        self.0.push(device);
    }

    pub fn forget(&mut self, key: &Key) {
        self.0.retain(|known| known.key != *key);
    }
}

/// Writes a file only this user can read, whole or not at all.
fn write_private(path: &Path, content: &[u8]) -> io::Result<()> {
    use io::Write;
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let unfinished = path.with_extension("new");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&unfinished)?;
    file.write_all(content)?;
    file.sync_all()?;
    fs::rename(unfinished, path)
}

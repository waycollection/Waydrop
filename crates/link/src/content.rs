//! What's in a file, on its way: in pieces, compressed where that helps.

use crate::{Error, channel::PIECE};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
};

/// The most of a file that goes in one piece, after the byte that says how it's packed.
pub(crate) const PART: usize = PIECE - 1;
const PLAIN: u8 = 0;
const ZSTD: u8 = 1;
/// What the sender says instead of a piece when the person stopped it.
pub(crate) const STOPPED: &[u8] = &[2];

/// Packs pieces of files. Photos, videos and archives don't get any smaller: after one try that
/// didn't help, the next ones aren't tried.
pub(crate) struct Packer {
    zstd: zstd::bulk::Compressor<'static>,
    packed: Vec<u8>,
    skip: u32,
    misses: u32,
}

impl Packer {
    pub fn new() -> io::Result<Self> {
        // The fastest level already keeps up with any Wi-Fi, on a phone too.
        Ok(Packer { zstd: zstd::bulk::Compressor::new(1)?, packed: vec![0; PIECE], skip: 0, misses: 0 })
    }

    /// For a new file, which may be of another kind.
    pub fn start(&mut self) {
        (self.skip, self.misses) = (0, 0);
    }

    pub fn pack(&mut self, part: &[u8]) -> &[u8] {
        if self.skip > 0 {
            self.skip -= 1;
        } else {
            // It has to save a tenth to be worth the other side's time.
            let room = part.len() * 9 / 10;
            match self.zstd.compress_to_buffer(part, &mut self.packed[1..1 + room]) {
                Ok(length) => {
                    self.misses = 0;
                    self.packed[0] = ZSTD;
                    return &self.packed[..1 + length];
                }
                Err(_) => {
                    self.misses = (self.misses + 1).min(8);
                    self.skip = 1 << self.misses;
                }
            }
        }
        self.packed[0] = PLAIN;
        self.packed[1..1 + part.len()].copy_from_slice(part);
        &self.packed[..1 + part.len()]
    }
}

pub(crate) struct Unpacker {
    zstd: zstd::bulk::Decompressor<'static>,
    part: Vec<u8>,
}

impl Unpacker {
    pub fn new() -> io::Result<Self> {
        Ok(Unpacker { zstd: zstd::bulk::Decompressor::new()?, part: vec![0; PART] })
    }

    /// Never gives more than [`PART`], whatever a piece claims to hold.
    pub fn unpack<'a>(&'a mut self, piece: &'a [u8]) -> Result<&'a [u8], Error> {
        match piece {
            STOPPED => Err(Error::Stopped),
            [PLAIN, part @ ..] => Ok(part),
            [ZSTD, packed @ ..] => {
                let length =
                    self.zstd.decompress_to_buffer(packed, &mut self.part[..]).map_err(|_| Error::Broken("a piece can't be unpacked"))?;
                Ok(&self.part[..length])
            }
            _ => Err(Error::Broken("a piece of an unknown kind")),
        }
    }
}

/// The hash of a file's first `bytes`. Leaves the file right after them.
pub(crate) fn hash_start(file: &mut File, bytes: u64) -> io::Result<[u8; 32]> {
    file.seek(SeekFrom::Start(0))?;
    let mut hash = blake3::Hasher::new();
    let mut left = bytes;
    let mut buffer = vec![0; 1 << 20];
    while left > 0 {
        let wanted = left.min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..wanted])?;
        hash.update(&buffer[..wanted]);
        left -= wanted as u64;
    }
    Ok(hash.finalize().into())
}

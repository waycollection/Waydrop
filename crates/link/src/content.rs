//! What's in files, on its way: in pieces, compressed where that helps.
//!
//! All the compressed pieces of a transfer are one stream, across files too, so each can refer to
//! what came before it. Photos, videos and archives don't get any smaller and go as they are,
//! outside of that stream.

use crate::{Error, channel::PIECE};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
};
use zstd::stream::raw::{CParameter, DParameter, Decoder, Encoder, InBuffer, Operation, OutBuffer};

/// How much of a file is read and packed at once.
pub(crate) const CHUNK: usize = 256 << 10;
/// The most that goes in one piece, after the byte that says what it is.
const PART: usize = PIECE - 1;
const PLAIN: u8 = 0;
const ZSTD: u8 = 1;
/// What the sender says instead of a piece when the person stopped it, and after the last one.
pub(crate) const STOPPED: &[u8] = &[2];
pub(crate) const END: &[u8] = &[3];
/// Smaller than this by a tenth at least, or it's not worth the other side's time.
const WORTH: usize = 9;
/// 8 MB: as far back as a piece can refer, and what the other side has to remember.
const WINDOW: u32 = 23;

pub(crate) struct Packer {
    stream: Encoder<'static>,
    tries: zstd::bulk::Compressor<'static>,
    tried: Vec<u8>,
    packed: Vec<u8>,
    skip: u32,
    misses: u32,
}

impl Packer {
    pub fn new() -> io::Result<Self> {
        let mut stream = Encoder::new(3)?;
        stream.set_parameter(CParameter::WindowLog(WINDOW))?;
        Ok(Packer { stream, tries: zstd::bulk::Compressor::new(1)?, tried: vec![0; 32 << 10], packed: vec![0; CHUNK + (CHUNK >> 4)], skip: 0, misses: 0 })
    }

    /// For a new file, which may be of another kind.
    pub fn start(&mut self) {
        (self.skip, self.misses) = (0, 0);
    }

    /// Whether a chunk gets smaller, from a bit of its middle. After one that didn't, fewer are
    /// tried.
    fn is_worth_it(&mut self, chunk: &[u8]) -> bool {
        if self.skip > 0 {
            self.skip -= 1;
            return false;
        }
        let length = chunk.len().min(self.tried.len());
        let start = (chunk.len() - length) / 2;
        let room = length * WORTH / 10;
        let fits = self.tries.compress_to_buffer(&chunk[start..start + length], &mut self.tried[..room]).is_ok();
        if fits {
            self.misses = 0;
        } else {
            self.misses = (self.misses + 1).min(6);
            self.skip = 1 << self.misses;
        }
        fits
    }

    /// Gives a chunk of up to [`CHUNK`] as pieces.
    pub fn pack(&mut self, chunk: &[u8], mut give: impl FnMut(Vec<u8>) -> Result<(), Error>) -> Result<(), Error> {
        let mut give_all = |kind: u8, content: &[u8]| content.chunks(PART).try_for_each(|part| give([&[kind], part].concat()));
        // Very small files are left to the stream: alone they never seem worth it.
        if chunk.len() > 512 && !self.is_worth_it(chunk) {
            return give_all(PLAIN, chunk);
        }
        let mut from = InBuffer::around(chunk);
        while from.pos() < chunk.len() {
            let mut to = OutBuffer::around(&mut self.packed[..]);
            self.stream.run(&mut from, &mut to)?;
            give_all(ZSTD, to.as_slice())?;
        }
        // So that all of this chunk can be unpacked before the next one is there.
        loop {
            let mut to = OutBuffer::around(&mut self.packed[..]);
            let left = self.stream.flush(&mut to)?;
            give_all(ZSTD, to.as_slice())?;
            if left == 0 {
                return Ok(());
            }
        }
    }
}

pub(crate) struct Unpacker {
    stream: Decoder<'static>,
    part: Vec<u8>,
}

impl Unpacker {
    pub fn new() -> io::Result<Self> {
        let mut stream = Decoder::new()?;
        // No more memory than an honest sender needs.
        stream.set_parameter(DParameter::WindowLogMax(WINDOW))?;
        Ok(Unpacker { stream, part: vec![0; 128 << 10] })
    }

    /// Gives what's in a piece, bit by bit: it can be far more than the piece itself. It's for
    /// `take` to stop at what the file should be.
    pub fn unpack(&mut self, piece: &[u8], mut take: impl FnMut(&[u8]) -> Result<(), Error>) -> Result<(), Error> {
        match piece {
            STOPPED => Err(Error::Stopped),
            [PLAIN, part @ ..] if !part.is_empty() => take(part),
            [ZSTD, packed @ ..] => {
                let mut from = InBuffer::around(packed);
                loop {
                    let mut to = OutBuffer::around(&mut self.part[..]);
                    self.stream.run(&mut from, &mut to).map_err(|_| Error::Broken("a piece can't be unpacked"))?;
                    let got = to.as_slice();
                    let is_full = got.len() == 128 << 10;
                    if !got.is_empty() {
                        take(got)?;
                    }
                    if from.pos() == packed.len() && !is_full {
                        return Ok(());
                    }
                }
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

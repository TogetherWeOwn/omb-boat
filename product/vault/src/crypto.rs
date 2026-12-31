use std::fmt;
use std::io::{self, Read, Write};
use std::str::FromStr;

use anyhow::{Result, ensure};
use orion::aead::SecretKey;
use orion::aead::streaming::{ABYTES, Nonce, StreamOpener, StreamSealer, StreamTag};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

const FRAME: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Digest([u8; 32]);

impl FromStr for Digest {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> Result<Self> {
        ensure!(
            text.len() == 64
                && text
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')),
            "expected a lowercase SHA-256 digest"
        );
        let mut bytes = [0; 32];
        hex::decode_to_slice(text, &mut bytes)?;
        Ok(Self(bytes))
    }
}

impl TryFrom<String> for Digest {
    type Error = anyhow::Error;

    fn try_from(text: String) -> Result<Self> {
        text.parse()
    }
}

impl From<Digest> for String {
    fn from(digest: Digest) -> Self {
        hex::encode(digest.0)
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&hex::encode(self.0))
    }
}

pub fn checksum(reader: impl Read) -> Result<Digest> {
    Ok(copy_hashed(reader, io::sink())?.1)
}

pub fn copy_hashed(mut reader: impl Read, mut writer: impl Write) -> Result<(u64, Digest)> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0; FRAME];
    let mut bytes = 0;
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            return Ok((bytes, Digest(hash.finalize().into())));
        }
        let block = &buffer[..count];
        writer.write_all(block)?;
        hash.update(block);
        bytes += count as u64;
    }
}

pub struct Seal<W> {
    output: W,
    sealer: StreamSealer,
    pending: Vec<u8>,
}

impl<W: Write> Seal<W> {
    pub fn new(mut output: W, key: &SecretKey) -> Result<Self> {
        let (sealer, nonce) = StreamSealer::new(key)?;
        output.write_all(nonce.as_ref())?;
        Ok(Self {
            output,
            sealer,
            pending: Vec::with_capacity(FRAME),
        })
    }

    fn emit(&mut self, tag: StreamTag) -> io::Result<()> {
        let ciphertext = self
            .sealer
            .seal_chunk(&self.pending, &tag)
            .map_err(stream_error)?;
        self.output.write_all(&ciphertext)?;
        self.pending.clear();
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<()> {
        self.emit(StreamTag::Finish)?;
        self.output.flush()
    }
}

impl<W: Write> Write for Seal<W> {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        let count = input.len().min(FRAME - self.pending.len());
        self.pending.extend_from_slice(&input[..count]);
        if self.pending.len() == FRAME {
            self.emit(StreamTag::Message)?;
        }
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

pub struct Unseal<R> {
    input: R,
    opener: StreamOpener,
    clear: io::Cursor<Vec<u8>>,
    finished: bool,
    ciphertext_hash: Sha256,
}

impl<R: Read> Unseal<R> {
    pub fn new(mut input: R, key: &SecretKey) -> Result<Self> {
        let mut nonce = [0; 24];
        input.read_exact(&mut nonce)?;
        Ok(Self {
            input,
            opener: StreamOpener::new(key, &Nonce::try_from(&nonce)?)?,
            clear: io::Cursor::new(Vec::new()),
            finished: false,
            ciphertext_hash: Sha256::new_with_prefix(nonce),
        })
    }

    pub fn finish(mut self, expected: Digest) -> Result<()> {
        ensure!(
            self.read(&mut [0])? == 0 && self.finished,
            "unexpected artifact payload"
        );
        let actual = Digest(self.ciphertext_hash.finalize().into());
        ensure!(actual == expected, "artifact SHA-256 differs from the pin");
        Ok(())
    }
}

impl<R: Read> Read for Unseal<R> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let count = self.clear.read(output)?;
        if count != 0 || self.finished || output.is_empty() {
            return Ok(count);
        }

        let mut encrypted = Vec::with_capacity(FRAME + ABYTES);
        (&mut self.input)
            .take((FRAME + ABYTES) as u64)
            .read_to_end(&mut encrypted)?;
        self.ciphertext_hash.update(&encrypted);
        let (clear, tag) = self.opener.open_chunk(&encrypted).map_err(stream_error)?;
        match tag {
            StreamTag::Message if clear.len() == FRAME => {}
            StreamTag::Finish if clear.len() < FRAME => self.finished = true,
            _ => return Err(stream_error(())),
        }
        self.clear = io::Cursor::new(clear);
        self.clear.read(output)
    }
}

fn stream_error(_: impl Sized) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid, incomplete, or unauthenticated artifact",
    )
}

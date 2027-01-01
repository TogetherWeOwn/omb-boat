use std::fs::File;
use std::io::{self, BufReader, Read, Write};
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use orion::aead::SecretKey;
use serde::{Deserialize, Serialize};

use crate::crypto::{Digest, Seal, Unseal};
use crate::tree::{Blobs, Content, Tree, verify_content};
use crate::{Receipt, private_file};

const FORMAT: &str = "omb-vault:1";
const JUICEFS_FORMAT: &str = "omb-vault:juicefs:1";
const MANIFEST_LIMIT: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy)]
pub struct Pin {
    pub generation: NonZeroU64,
    pub sha256: Digest,
}

impl Pin {
    pub fn parent(generation: NonZeroU64, sha256: Option<Digest>) -> Result<Option<Self>> {
        match (NonZeroU64::new(generation.get() - 1), sha256) {
            (None, None) => Ok(None),
            (Some(generation), Some(sha256)) => Ok(Some(Self { generation, sha256 })),
            _ => anyhow::bail!(
                "generation 1 requires no parent; later generations require the previous SHA-256"
            ),
        }
    }

    pub fn path(self, vault: &Path) -> PathBuf {
        vault.join(name(self.generation))
    }

    pub fn receipt(self) -> Receipt {
        Receipt {
            generation: self.generation,
            sha256: self.sha256,
            artifact: name(self.generation),
        }
    }
}

pub fn name(generation: NonZeroU64) -> String {
    format!("{generation}.ombv")
}

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    format: String,
    generation: NonZeroU64,
    parent_sha256: Option<Digest>,
    pub tree: Tree,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    juicefs_marker: Option<Content>,
    payloads: Vec<Content>,
}

impl Manifest {
    pub fn build(
        generation: NonZeroU64,
        parent_sha256: Option<Digest>,
        tree: Tree,
        juicefs_marker: Option<Content>,
        parent: Option<&Self>,
    ) -> Result<Self> {
        let mut manifest = Self {
            format: if juicefs_marker.is_some() {
                JUICEFS_FORMAT
            } else {
                FORMAT
            }
            .into(),
            generation,
            parent_sha256,
            tree,
            juicefs_marker,
            payloads: Vec::new(),
        };
        manifest.payloads = manifest.delta(parent)?;
        Ok(manifest)
    }

    pub fn is_juicefs(&self) -> bool {
        self.juicefs_marker.is_some()
    }

    pub fn verify(&self, blobs: &Blobs) -> Result<()> {
        crate::tree::verify(&self.tree, blobs, self.is_juicefs())
    }

    fn marker(&self) -> Result<Content> {
        match self.juicefs_marker {
            Some(marker) => Ok(marker),
            None => self.tree.marker(),
        }
    }

    fn delta(&self, parent: Option<&Self>) -> Result<Vec<Content>> {
        let current = self.tree.contents();
        if let Some(parent) = parent {
            ensure!(
                self.marker()? == parent.marker()?,
                "volume identity changed between generations"
            );
            let previous = parent.tree.contents();
            Ok(current.difference(&previous).copied().collect())
        } else {
            Ok(current.into_iter().collect())
        }
    }

    fn parse(reader: &mut impl Read, generation: NonZeroU64) -> Result<Self> {
        let mut length = [0; 4];
        reader.read_exact(&mut length)?;
        let length = u32::from_be_bytes(length) as usize;
        ensure!(
            (1..=MANIFEST_LIMIT).contains(&length),
            "invalid artifact manifest size"
        );
        let mut bytes = vec![0; length];
        reader.read_exact(&mut bytes)?;
        let manifest: Self = serde_json::from_slice(&bytes).context("invalid artifact manifest")?;
        ensure!(
            matches!(
                (manifest.format.as_str(), manifest.juicefs_marker),
                (FORMAT, None) | (JUICEFS_FORMAT, Some(Content { size: 1..=4096, .. }))
            ),
            "unsupported vault format"
        );
        ensure!(
            manifest.generation == generation,
            "artifact generation differs from the pin"
        );
        manifest.tree.validate(manifest.is_juicefs())?;
        Pin::parent(generation, manifest.parent_sha256)?;
        let contents = manifest.tree.contents();
        ensure!(
            manifest.payloads.windows(2).all(|pair| pair[0] < pair[1])
                && manifest.payloads.iter().all(|item| contents.contains(item)),
            "invalid artifact payload list"
        );
        Ok(manifest)
    }
}

pub fn read_manifest(path: &Path, key: &SecretKey, generation: NonZeroU64) -> Result<Manifest> {
    let mut reader = Unseal::new(BufReader::new(private_file(path)?), key)?;
    Manifest::parse(&mut reader, generation)
}

pub fn write(file: &mut File, key: &SecretKey, manifest: &Manifest, blobs: &Blobs) -> Result<()> {
    let bytes = serde_json::to_vec(manifest)?;
    ensure!(bytes.len() <= MANIFEST_LIMIT, "too many manifest bytes");
    let mut sealed = Seal::new(file, key)?;
    sealed.write_all(&(bytes.len() as u32).to_be_bytes())?;
    sealed.write_all(&bytes)?;
    for item in &manifest.payloads {
        let file = File::open(blobs.path(*item))?;
        ensure!(
            file.metadata()?.len() == item.size,
            "staged file length changed"
        );
        verify_content(file, &mut sealed, *item)?;
    }
    sealed.finish()?;
    Ok(())
}

pub fn replay(
    vault: &Path,
    key: &SecretKey,
    head: Pin,
    staged_head: Option<&Path>,
    output: &Blobs,
) -> Result<Manifest> {
    let mut current = head;
    let mut path = staged_head.map_or_else(|| head.path(vault), Path::to_owned);
    let mut needed = None;
    let mut head_manifest = None;
    let mut child: Option<Manifest> = None;
    loop {
        let file = private_file(&path)
            .with_context(|| format!("open generation {}", current.generation))?;
        let mut reader = Unseal::new(BufReader::new(file), key)?;
        let manifest = Manifest::parse(&mut reader, current.generation)?;
        if let Some(child) = child.take() {
            ensure!(
                child.payloads == child.delta(Some(&manifest))?,
                "incremental payload does not match the parent"
            );
            if head_manifest.is_none() {
                head_manifest = Some(child);
            }
        }

        let needed = needed.get_or_insert_with(|| manifest.tree.contents());
        for item in &manifest.payloads {
            if needed.remove(item) {
                let recovered = output.ingest((&mut reader).take(item.size))?;
                ensure!(
                    recovered == *item,
                    "file bytes differ from artifact manifest"
                );
            } else {
                verify_content(&mut reader, io::sink(), *item)?;
            }
        }
        reader.finish(current.sha256)?;

        if let Some(parent) = Pin::parent(current.generation, manifest.parent_sha256)? {
            child = Some(manifest);
            current = parent;
            path = parent.path(vault);
        } else {
            ensure!(
                manifest.payloads == manifest.delta(None)? && needed.is_empty(),
                "incomplete base generation or missing file bytes"
            );
            return Ok(head_manifest.unwrap_or(manifest));
        }
    }
}

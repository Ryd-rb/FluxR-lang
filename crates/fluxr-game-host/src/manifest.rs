use crate::{CAPABILITIES, Fault, HOST_PROFILE, Result, native_identity};
use fluxr::game_api::ABI_VERSION;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub manifest_version: u16,
    pub profile: String,
    pub abi_version: String,
    pub native_identity: Option<String>,
    pub source: PathBuf,
    pub asset_root: PathBuf,
    pub asset_catalog: PathBuf,
    pub state_schema_id: String,
    pub required_capabilities: Vec<String>,
    pub frame_instructions: u64,
    pub frame_cells: usize,
    /// Explicit paths to entity uints in authored state. Ordinary equal uints
    /// are never inferred to be resources. Paths index record/list cells.
    #[serde(default)]
    pub state_entities: Vec<Vec<usize>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    schema: String,
    resources: Vec<String>,
    #[serde(default, deserialize_with = "unique_imports")]
    imports: std::collections::BTreeMap<u64, crate::assets::Source>,
}

fn unique_imports<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> std::result::Result<std::collections::BTreeMap<u64, crate::assets::Source>, D::Error> {
    struct Imports;
    impl<'de> serde::de::Visitor<'de> for Imports {
        type Value = std::collections::BTreeMap<u64, crate::assets::Source>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a bounded catalog of unique asset IDs")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            use serde::de::Error;
            let mut result = std::collections::BTreeMap::new();
            while let Some((id, source)) = map.next_entry()? {
                if result.len() >= crate::presentation::MAX_ASSETS {
                    return Err(A::Error::custom("asset catalog bound"));
                }
                if result.insert(id, source).is_some() {
                    return Err(A::Error::custom("duplicate asset ID"));
                }
            }
            Ok(result)
        }
    }
    de.deserialize_map(Imports)
}

#[derive(Clone)]
pub struct Assets {
    pub root: PathBuf,
    pub catalog: Vec<u8>,
    pub imports: std::collections::BTreeMap<u64, crate::assets::Source>,
}

pub fn read(path: &Path, max: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(max + 1).read_to_end(&mut bytes))
        .map_err(|e| Fault::new("io", "load", format!("{}: {e}", path.display())))?;
    if bytes.len() as u64 > max {
        return Err(Fault::new(
            "limit",
            "load",
            format!("{} exceeds {max} bytes", path.display()),
        ));
    }
    Ok(bytes)
}

/// Canonical containment also rejects junction/symlink escapes. These are
/// trusted local game files; concurrent hostile filesystem mutation is not a
/// sandbox guarantee. No host operation writes into a game bundle.
pub(crate) fn child(root: &Path, relative: &Path) -> Result<PathBuf> {
    if relative.as_os_str().is_empty()
        || !relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(Fault::new(
            "asset_root",
            "load",
            "bundle paths must be nonempty relative paths without traversal",
        ));
    }
    let path = root
        .join(relative)
        .canonicalize()
        .map_err(|e| Fault::new("asset_root", "load", e.to_string()))?;
    if !path.starts_with(root) {
        return Err(Fault::new(
            "asset_root",
            "load",
            "bundle path escapes its canonical root",
        ));
    }
    Ok(path)
}

impl Manifest {
    pub fn load(path: &Path) -> Result<(Self, String, Assets)> {
        let bytes = read(path, 16384)?;
        let manifest: Self = serde_json::from_slice(&bytes)
            .map_err(|e| Fault::new("manifest", "load", e.to_string()))?;
        if manifest.manifest_version != 1
            || manifest.profile != HOST_PROFILE
            || manifest.abi_version != ABI_VERSION
        {
            return Err(Fault::new(
                "incompatible",
                "load",
                "unsupported manifest, host profile or game ABI",
            ));
        }
        if manifest.state_entities.len() > 256
            || manifest.state_entities.iter().enumerate().any(|(i, path)| {
                path.len() > 16
                    || path.iter().any(|n| *n > 65535)
                    || manifest.state_entities[..i].contains(path)
            })
        {
            return Err(Fault::new(
                "state_resources",
                "load",
                "invalid or duplicate entity reference paths",
            ));
        }
        if manifest
            .native_identity
            .as_ref()
            .is_some_and(|id| id != &native_identity())
        {
            return Err(Fault::new(
                "native_identity",
                "load",
                "native identity changed; build a matching native host explicitly, then query --capabilities",
            ));
        }
        if manifest.required_capabilities.len() > CAPABILITIES.len()
            || manifest
                .required_capabilities
                .iter()
                .enumerate()
                .any(|(i, cap)| {
                    !CAPABILITIES.contains(&cap.as_str())
                        || manifest.required_capabilities[..i].contains(cap)
                })
        {
            return Err(Fault::new(
                "capability",
                "load",
                "missing or duplicate required capability; install a host with that capability (loading never invokes Cargo)",
            ));
        }
        let id = manifest.state_schema_id.as_str();
        let valid_schema = id.rsplit_once("@v").is_some_and(|(name, version)| {
            !name.is_empty()
                && name.len() <= 64
                && name.as_bytes()[0].is_ascii_lowercase()
                && name
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
                && !version.is_empty()
                && version.len() <= 4
                && !version.starts_with('0')
                && version.bytes().all(|c| c.is_ascii_digit())
        });
        if !valid_schema
            || !(1..=1_000_000).contains(&manifest.frame_instructions)
            || !(1..=1_000_000).contains(&manifest.frame_cells)
        {
            return Err(Fault::new(
                "limit",
                "load",
                "invalid state schema ID or frame budgets (1..=1000000)",
            ));
        }
        let manifest_path = path
            .canonicalize()
            .map_err(|e| Fault::new("io", "load", e.to_string()))?;
        let root = manifest_path
            .parent()
            .ok_or_else(|| Fault::new("manifest", "load", "manifest has no parent"))?;
        let source = String::from_utf8(read(&child(root, &manifest.source)?, 8 * 1024 * 1024)?)
            .map_err(|e| Fault::new("source", "load", e.to_string()))?;
        let asset_root = child(root, &manifest.asset_root)?;
        if !asset_root.is_dir() {
            return Err(Fault::new(
                "asset_root",
                "load",
                "asset root must be an existing directory",
            ));
        }
        let catalog = read(&child(&asset_root, &manifest.asset_catalog)?, 16384)?;
        let decoded: Catalog = serde_json::from_slice(&catalog)
            .map_err(|e| Fault::new("assets", "load", e.to_string()))?;
        let schema_ok = match decoded.schema.as_str() {
            "fluxr-game-primitives-v1" => decoded.imports.is_empty(),
            "fluxr-game-assets-v1" => !decoded.imports.is_empty(),
            _ => false,
        };
        if !schema_ok
            || decoded.resources != ["unit-box"]
            || decoded.imports.len() > crate::presentation::MAX_ASSETS
            || decoded.imports.iter().any(|(id, source)| {
                *id == 0
                    || !source.semantic
                    || (source.format == fluxr::native_runtime::asset_data::Format::Glb
                        && *id >= 512)
                    || source.format == fluxr::native_runtime::asset_data::Format::Texture
            })
        {
            return Err(Fault::new(
                "capability",
                "load",
                "bounded semantic rigid/audio catalog required; unit-box remains resource zero",
            ));
        }
        if !decoded.imports.is_empty()
            && !manifest
                .required_capabilities
                .iter()
                .any(|cap| cap == "assets.catalog")
        {
            return Err(Fault::new(
                "capability",
                "load",
                "imported catalog requires assets.catalog capability",
            ));
        }
        Ok((
            manifest,
            source,
            Assets {
                root: asset_root,
                catalog,
                imports: decoded.imports,
            },
        ))
    }
}

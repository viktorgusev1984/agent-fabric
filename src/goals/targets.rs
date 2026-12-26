//! An owner grants a named directory, never an arbitrary path in a goal.
use super::*;
use std::os::unix::fs::MetadataExt;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recipient {
    agent: String,
    version: V,
    scope: String,
    path: PathBuf,
}

fn resolve(f: &Factory, g: &Goal, id: &str) -> Result<(PathBuf, V)> {
    if matches!(id, "workspace" | "archive") {
        return Ok((f.root.clone(), V::Null));
    }
    let raw = parse(&read_limited(
        fs::File::open(f.root.join("goal-targets.json"))?,
        65536,
    )?)?;
    let r: Recipient = serde_json::from_value(raw[id].clone())?;
    ensure!(
        r.agent == g.agent
            && r.version == g.version
            && r.scope == g.scope
            && r.path.is_absolute()
            && r.path.canonicalize()? == r.path,
        "Недоступный адресат"
    );
    let meta = r.path.symlink_metadata()?;
    ensure!(meta.is_dir(), "Требуется каталог");
    let pin = hash(&json!([raw[id], meta.dev(), meta.ino()]));
    Ok((r.path, json!(pin)))
}

pub(super) fn pins(f: &Factory, g: &Goal) -> Result<V> {
    let mut pins = json!({});
    for id in &g.targets {
        let (_, pin) = resolve(f, g, id)
            .map_err(|_| anyhow!("Проверьте разрешение и каталог адресата {id}"))?;
        if !pin.is_null() {
            pins[id] = pin;
        }
    }
    Ok(pins)
}
pub(super) fn matches(f: &Factory, g: &Goal, expected: &V) -> bool {
    pins(f, g).is_ok_and(|v| v == *expected || (expected.is_null() && v == json!({})))
}

pub(super) fn root(r: &Run<'_>, id: &str) -> Result<PathBuf> {
    let (path, pin) = resolve(r.f, r.g, id)?;
    ensure!(pin == r.d["target_bindings"][id], "Адресат изменён");
    Ok(path)
}

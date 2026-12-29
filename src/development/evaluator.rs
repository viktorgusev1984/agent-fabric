//! Pin the local checker and the review contract for the lifetime of a job.
use super::*;
use sha2::{Digest, Sha256};

fn executable(path: &str) -> Result<Option<String>> {
    let path = Path::new(path);
    if !path.is_absolute() {
        return Ok(None);
    }
    let metadata = match path.metadata() {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    if !metadata.is_file() {
        return Ok(None);
    }
    let mut input = fs::File::open(path)?;
    #[cfg(unix)]
    let before = identity(&input)?;
    #[cfg(unix)]
    if let Some(key) = &before {
        if let Some((_, _, value)) = RECENT.lock().unwrap().iter().find(|(k, ..)| k == key) {
            return Ok(Some(value.clone()));
        }
    }
    let mut digest = Sha256::new();
    std::io::copy(&mut input, &mut digest)?;
    let value = format!("{:x}", digest.finalize());
    #[cfg(unix)]
    if let Some(key) = before {
        ensure!(
            Some(key) == identity(&input)?,
            "Файл проверки изменился во время чтения"
        );
        let mut recent = RECENT.lock().unwrap();
        if recent.len() == 8 {
            recent.pop_front();
        }
        recent.push_back((key, input, value.clone()));
    }
    Ok(Some(value))
}

// Retain the open file to exclude inode reuse. Rehash small scripts,
// recent writes and timestamps without subsecond precision every time.
#[cfg(unix)]
type Identity = (u64, u64, u64, i64, i64, i64, i64);
#[cfg(unix)]
type Entries = std::collections::VecDeque<(Identity, fs::File, String)>;
#[cfg(unix)]
static RECENT: std::sync::LazyLock<std::sync::Mutex<Entries>> =
    std::sync::LazyLock::new(Default::default);

#[cfg(unix)]
fn identity(file: &fs::File) -> Result<Option<Identity>> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata()?;
    Ok((m.is_file()
        && m.len() > 1024 * 1024
        && m.ctime_nsec() != 0
        && m.ctime() < Utc::now().timestamp() - 1)
        .then(|| {
            (
                m.dev(),
                m.ino(),
                m.len(),
                m.mtime(),
                m.mtime_nsec(),
                m.ctime(),
                m.ctime_nsec(),
            )
        }))
}

pub(super) fn fingerprint(t: &Team, p: &Policy, strong: Option<&V>) -> Result<String> {
    let contents = p
        .check
        .iter()
        .map(|arg| executable(arg))
        .collect::<Result<Vec<_>>>()?;
    let mut dependencies = Vec::new();
    for file in &p.check_inputs {
        dependencies.push(executable(file)?.context("Недоступна зависимость проверки")?);
    }
    let reviewers =
        ["tester", "critic"].map(|role| json!([role, t.roles.get(role), t.setup(role)]));
    Ok(hash(&json!([
        "acceptance-v1",
        p.check,
        contents,
        dependencies,
        reviewers,
        t.model,
        strong,
        cycle::review_instruction(1, 1),
        cycle::review_instruction(2, 2)
    ])))
}

pub(super) fn verify(t: &Team, p: &Policy, j: &Job) -> Result<()> {
    if let Some(expected) = &j.evaluator {
        ensure!(
            &fingerprint(t, p, j.strong.as_ref())? == expected,
            "Изменилась версия проверки или оценщика. Создайте задачу с новыми условиями"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn script_replacement_at_the_same_absolute_path_changes_its_fingerprint() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("checker");
        let path = file.to_str().unwrap();
        assert_eq!(executable(path)?, None);
        fs::write(&file, b"exit 1")?;
        let before = executable(path)?;
        assert_eq!(before, Some(digest(b"exit 1")));
        fs::write(&file, b"exit 0")?;
        assert_ne!(before, executable(path)?);
        assert_eq!(executable("relative")?, None);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn large_checker_with_restored_mtime_cannot_reuse_old_digest() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("runtime");
        let file = path.to_str().unwrap();
        fs::write(&path, vec![1u8; 1048577])?;
        let mtime = path.metadata()?.modified()?;
        std::thread::sleep(std::time::Duration::from_secs(2));
        let before = executable(file)?;
        assert_eq!(before, executable(file)?);
        fs::write(&path, vec![2u8; 1048577])?;
        fs::File::options()
            .write(true)
            .open(&path)?
            .set_modified(mtime)?;
        assert_ne!(before, executable(file)?);
        Ok(())
    }
}

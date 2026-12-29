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
    let mut digest = Sha256::new();
    std::io::copy(&mut input, &mut digest)?;
    Ok(Some(format!("{:x}", digest.finalize())))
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
}

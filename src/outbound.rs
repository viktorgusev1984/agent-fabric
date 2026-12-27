use super::*;

// This check is stricter than the storage validator. Never forward even a
// credential field name or a parser/test fixture to the model.
pub(crate) fn check(v: &V) -> Result<()> {
    provider::check(v)?;
    let blocked = re!(
        r"(?i)password|passwd|парол[ьяеюи]|api[ _-]?key|(?:access|refresh|auth)[ _-]?token|bearer\b|authorization\b|private[ _-]?key|client[ _-]?secret|github_pat_|glpat-|\bgh[pousr]_|(?:^|\W)sk-[a-zA-Z0-9_-]{6,}"
    );
    ensure!(
        !blocked.is_match(&v.to_string()),
        "Локальная защита. Фрагмент с признаками учётных данных не отправлен"
    );
    Ok(())
}
pub(crate) fn messages(v: &V) -> Result<()> {
    check(v)?;
    for m in list(v)? {
        check(&m["content"])?;
    }
    Ok(())
}
pub(crate) fn final_input(input: &mut fs::File) -> Result<()> {
    use std::io::Seek;
    input.rewind()?;
    let raw = read_limited(&mut *input, 192 * 1024)?;
    check(&json!(raw))?;
    input.rewind()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_before_client_selection_or_http() -> Result<()> {
        for marker in [
            "password",
            "PaSsWoRd",
            "passwd",
            "Bearer fake",
            "API_KEY",
            "authorization",
            "refreshToken",
            "client_secret",
            "private key",
            "пароль",
            r#"s.strip_prefix("password=")"#,
        ] {
            for role in ["system", "user"] {
                let v = json!([{"role":role,"content":format!("context {marker}")}]);
                let e = provider::request(&json!({"client":"never-call"}), &v, true, false)
                    .unwrap_err();
                assert!(e.to_string().contains("не отправлен") || e.to_string().contains("секрет"));
                assert!(!e.to_string().contains(marker));
                let mut file = tempfile::tempfile()?;
                file.write_all(v.to_string().as_bytes())?;
                assert!(final_input(&mut file).is_err());
            }
        }
        let mut safe = tempfile::tempfile()?;
        safe.write_all(b"ordinary code")?;
        final_input(&mut safe)?;
        assert_eq!(read_limited(safe, 1024)?, "ordinary code");
        Ok(())
    }
}

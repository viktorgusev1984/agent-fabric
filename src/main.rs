use anyhow::{Context, Result, anyhow, bail, ensure};
use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as V, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

macro_rules! re {
    ($s:expr) => {{
        static PATTERN: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new($s).unwrap());
        &*PATTERN
    }};
}
#[derive(Debug)]
struct Status(u16, &'static str);
impl std::fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(self.1)
    }
}
impl std::error::Error for Status {}
fn conflict(message: &'static str) -> anyhow::Error {
    Status(409, message).into()
}
fn absent(message: &'static str) -> anyhow::Error {
    Status(404, message).into()
}
const LIMIT: usize = 12 * 1024 * 1024;
fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, false)
}
fn digest(data: impl AsRef<[u8]>) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(data))
}
fn hash(data: &V) -> String {
    digest(data.to_string())
}
fn read_limited(input: impl Read, limit: usize) -> Result<String> {
    let mut buf = Vec::new();
    input.take(limit as u64 + 1).read_to_end(&mut buf)?;
    ensure!(buf.len() <= limit, "Превышен размер данных");
    String::from_utf8(buf).map_err(|_| anyhow!("Требуется UTF-8"))
}
fn text(v: &V) -> Result<&str> {
    v.as_str().context("Требуется текст")
}
fn list(v: &V) -> Result<&Vec<V>> {
    v.as_array().context("Требуется массив")
}
fn exact(v: &V, keys: &[&str]) -> bool {
    v.as_object()
        .is_some_and(|o| o.len() == keys.len() && keys.iter().all(|k| o.contains_key(*k)))
}
fn fields(v: &V, keys: &[&str]) -> V {
    V::Object(keys.iter().map(|&k| (k.into(), v[k].clone())).collect())
}
mod strict;
use strict::parse;
mod development;
mod engine;
mod exchange;
mod pipeline;
mod releases;
mod workbook;
use engine::Factory;
mod autonomous;
mod catalog;
mod checks;
mod cli;
mod generation;
mod gitlab;
mod goals;
mod grounding;
mod harness;
mod history;
mod lab;
mod learning;
mod mcp;
mod native;
mod overview;
mod package;
mod patterns;
mod plan;
mod progress;
mod outbound;
mod provider;
mod semantic;
mod server;
mod session;
mod tools;

fn main() {
    // Only the owner should see the database, raw inputs and generated reports.
    unsafe {
        libc::umask(0o077);
    }
    let status = cli::run().unwrap_or_else(|e| {
        eprintln!("{e}");
        1
    });
    std::process::exit(status);
}

#[cfg(test)]
mod tests;

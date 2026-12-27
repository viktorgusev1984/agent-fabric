//! Проверенный план и стабильный топологический порядок.
use super::*;
use std::collections::BTreeSet;
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Node {
    pub id: String,
    pub goal: String,
    pub assignee: String,
    pub depends_on: Vec<String>,
    // Закреплённые текстовые файлы: относительный путь -> содержимое.
    pub inputs: BTreeMap<String, String>,
    // Каждая область разрешает запись файла или его поддерева.
    pub writes: Vec<String>,
}

#[cfg(test)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    nodes: Vec<Node>,
}

#[derive(Clone, Debug)]
pub(super) struct Graph {
    ordered: Vec<Node>,
    ancestors: BTreeMap<String, BTreeSet<String>>,
}

pub(super) fn valid_path(path: &str) -> bool {
    // Без нормализации Unicode допускаем только ASCII: на APFS разные
    // канонические представления имени могут обозначать один файл.
    !path.is_empty()
        && path.is_ascii()
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.eq_ignore_ascii_case(".git"))
}

// Консервативное сравнение для переноса плана между томами с разной
// чувствительностью к регистру. Разрешения проверяются по исходному пути.
pub(super) fn path_key(path: &str) -> PathBuf {
    path.chars()
        .flat_map(char::to_lowercase)
        .flat_map(char::to_uppercase)
        .collect::<String>()
        .into()
}

pub(super) fn distinct_paths<'a>(paths: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = BTreeSet::new();
    let mut original = Vec::new();
    for path in paths {
        if !valid_path(path) || !seen.insert(path_key(path)) {
            return false;
        }
        original.push(path);
    }
    // Общий каталог должен иметь единое написание: на регистронезависимом томе
    // Src/a.txt и src/b.txt попали бы в один каталог, а материализация входов
    // вернула бы их с одинаковым написанием родителя, искажая закреплённые пути.
    let mut directories = BTreeMap::<PathBuf, &str>::new();
    for path in &original {
        for (end, _) in path.match_indices('/') {
            let prefix = &path[..end];
            if directories
                .insert(path_key(prefix), prefix)
                .is_some_and(|previous| previous != prefix)
            {
                return false;
            }
        }
    }
    seen.iter()
        .all(|path| !path.ancestors().skip(1).any(|parent| seen.contains(parent)))
}

impl Node {
    #[cfg(test)]
    pub(super) fn permits(&self, path: &str) -> bool {
        valid_path(path)
            && self
                .writes
                .iter()
                .any(|scope| Path::new(path).starts_with(scope))
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            !self.id.trim().is_empty()
                && self.id == self.id.trim()
                && !self.goal.trim().is_empty()
                && !self.assignee.trim().is_empty()
                && self.assignee == self.assignee.trim()
                && !self.inputs.is_empty()
                && !self.writes.is_empty(),
            "Неполное описание узла {}",
            self.id
        );
        ensure!(
            self.depends_on.iter().collect::<BTreeSet<_>>().len() == self.depends_on.len(),
            "Повтор зависимости в узле {}",
            self.id
        );
        ensure!(
            distinct_paths(self.inputs.keys().map(String::as_str))
                && distinct_paths(self.writes.iter().map(String::as_str)),
            "Некорректные или пересекающиеся пути узла {}",
            self.id
        );
        Ok(())
    }
}

impl Graph {
    #[cfg(test)]
    pub(super) fn parse(plan: &str) -> Result<Self> {
        Self::new(serde_json::from_str::<Plan>(plan)?.nodes)
    }

    pub(super) fn new(nodes: Vec<Node>) -> Result<Self> {
        ensure!(!nodes.is_empty(), "План не содержит задач");
        let mut remaining = BTreeMap::new();
        for node in nodes {
            node.validate()?;
            let id = node.id.clone();
            ensure!(
                remaining.insert(id.clone(), node).is_none(),
                "Повтор узла {id}"
            );
        }
        for node in remaining.values() {
            for dep in &node.depends_on {
                ensure!(
                    remaining.contains_key(dep),
                    "Нет зависимости {dep} для {}",
                    node.id
                );
            }
        }
        let mut ordered = Vec::<Node>::new();
        let mut ancestors = BTreeMap::<String, BTreeSet<String>>::new();
        while !remaining.is_empty() {
            // Из всех готовых узлов всегда выбираем минимальный идентификатор.
            let id = remaining
                .values()
                .find(|n| n.depends_on.iter().all(|d| ancestors.contains_key(d)))
                .map(|n| n.id.clone())
                .context("Цикл зависимостей в плане")?;
            let node = remaining.remove(&id).unwrap();
            let mut parents = BTreeSet::new();
            for dep in &node.depends_on {
                parents.insert(dep.clone());
                parents.extend(ancestors[dep].iter().cloned());
            }
            for other in &ordered {
                if parents.contains(&other.id) {
                    continue;
                }
                ensure!(
                    node.assignee != other.assignee,
                    "Конфликт назначения {} и {}",
                    id,
                    other.id
                );
                ensure!(
                    distinct_paths(node.writes.iter().chain(&other.writes).map(String::as_str)),
                    "Конфликт записи {} и {}",
                    id,
                    other.id
                );
            }
            ancestors.insert(id, parents);
            ordered.push(node);
        }
        Ok(Self { ordered, ancestors })
    }

    pub(super) fn nodes(&self) -> &[Node] {
        &self.ordered
    }

    pub(super) fn precedes(&self, parent: &str, child: &str) -> bool {
        self.ancestors
            .get(child)
            .is_some_and(|set| set.contains(parent))
    }

    pub(super) fn affected(&self, id: &str) -> Result<BTreeSet<String>> {
        ensure!(self.ancestors.contains_key(id), "Нет узла {id}");
        Ok(self
            .ordered
            .iter()
            .filter(|n| n.id == id || self.precedes(id, &n.id))
            .map(|n| n.id.clone())
            .collect())
    }
}

#[cfg(test)]
pub(super) fn sample(id: &str, deps: &[&str]) -> Node {
    Node {
        id: id.into(),
        goal: format!("Выполнить {id}"),
        assignee: format!("worker-{id}"),
        depends_on: deps.iter().map(|s| (*s).into()).collect(),
        inputs: BTreeMap::from([("base.txt".into(), "base".into())]),
        writes: vec![format!("{id}.txt")],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_orders_complete_plan() {
        let plan = json!({"nodes":[sample("c", &["a", "b"]), sample("b", &[]), sample("a", &[])]});
        let graph = Graph::parse(&plan.to_string()).unwrap();
        assert_eq!(
            graph
                .nodes()
                .iter()
                .map(|n| n.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        assert!(graph.precedes("a", "c"));
        assert!(!graph.precedes("a", "b"));
        assert!(Graph::parse(r#"{"nodes":[{"id":"a"}]}"#).is_err());
        assert!(Graph::parse(r#"{"nodes":[]}"#).is_err());
    }

    #[test]
    fn rejects_invalid_nodes_edges_and_assignments() {
        let a = sample("a", &[]);
        assert!(Graph::new(vec![a.clone(), a.clone()]).is_err());
        assert!(Graph::new(vec![sample("b", &["missing"])]).is_err());
        assert!(Graph::new(vec![sample("a", &["b"]), sample("b", &["a"])]).is_err());
        assert!(Graph::new(vec![a.clone(), sample("b", &["a", "a"])]).is_err());
        let mut b = sample("b", &[]);
        b.goal.clear();
        assert!(Graph::new(vec![b]).is_err());
        let mut b = sample("b", &[]);
        b.inputs.clear();
        assert!(Graph::new(vec![b]).is_err());
        let mut b = sample("b", &[]);
        b.assignee = a.assignee.clone();
        assert!(Graph::new(vec![a.clone(), b]).is_err());
        for path in ["../out", "/out", "a//b", ".git/config", "a/../b"] {
            let mut bad = a.clone();
            bad.writes = vec![path.into()];
            assert!(Graph::new(vec![bad]).is_err());
        }
    }

    #[test]
    fn rejects_case_aliases_in_inputs_and_write_scopes() {
        let mut a = sample("a", &[]);
        a.inputs = BTreeMap::from([
            ("A.txt".into(), "first".into()),
            ("a.txt".into(), "second".into()),
        ]);
        assert!(Graph::new(vec![a.clone()]).is_err());
        a.inputs = sample("a", &[]).inputs;
        a.writes = vec!["SRC".into(), "src/file.rs".into()];
        assert!(Graph::new(vec![a.clone()]).is_err());
        a.writes = vec!["src/Foo.rs".into()];
        assert!(!a.permits("src/foo.rs"));
        let mut b = sample("b", &[]);
        for scope in ["src/foo.rs", "SRC", "Src/FOO.rs/child"] {
            b.writes = vec![scope.into()];
            assert!(Graph::new(vec![a.clone(), b.clone()]).is_err());
        }
        b.writes = vec!["src/foobar.rs".into()];
        assert!(Graph::new(vec![a.clone(), b.clone()]).is_ok());
        b.writes = vec!["src/foo.rs".into()];
        b.depends_on.push("a".into());
        assert!(Graph::new(vec![a, b]).is_ok());
    }

    #[test]
    fn rejects_inconsistent_directory_case_in_shared_paths() {
        // На регистронезависимом томе Src/a.txt и src/b.txt оказались бы в одном
        // каталоге, поэтому единообразие регистра общих префиксов проверяется
        // заранее, до материализации входов.
        assert!(!distinct_paths(["Src/a.txt", "src/b.txt"].into_iter()));
        assert!(!distinct_paths(
            ["src/Lib/a.txt", "src/lib/b.txt"].into_iter()
        ));
        assert!(!distinct_paths(
            ["Src/first/a.txt", "src/second/b.txt"].into_iter()
        ));
        assert!(distinct_paths(
            ["Src/Lib/a.txt", "Src/Lib/b.txt"].into_iter()
        ));
        assert!(distinct_paths(["src/a.txt", "src/b.txt"].into_iter()));

        let mut a = sample("a", &[]);
        a.inputs = BTreeMap::from([
            ("Src/a.txt".into(), "first".into()),
            ("src/b.txt".into(), "second".into()),
        ]);
        assert!(Graph::new(vec![a]).is_err());
        let mut a = sample("a", &[]);
        a.writes = vec!["Src/a.txt".into(), "src/b.txt".into()];
        assert!(Graph::new(vec![a]).is_err());
        let mut a = sample("a", &[]);
        a.writes = vec!["Src/Lib/a.txt".into(), "Src/Lib/b.txt".into()];
        assert!(Graph::new(vec![a]).is_ok());
    }

    #[test]
    fn rejects_inconsistent_directory_case_between_independent_writers() {
        let mut a = sample("a", &[]);
        let mut b = sample("b", &[]);
        for (left, right) in [
            ("Src/a.txt", "src/b.txt"),
            ("src/Lib/a.txt", "src/lib/b.txt"),
            ("Src/first/a.txt", "src/second/b.txt"),
        ] {
            a.writes = vec![left.into()];
            b.writes = vec![right.into()];
            let err = Graph::new(vec![a.clone(), b.clone()]).unwrap_err();
            assert!(err.to_string().contains("Конфликт записи"));
        }
        a.writes = vec!["Src/Lib/a.txt".into()];
        b.writes = vec!["Src/Lib/b.txt".into()];
        assert!(Graph::new(vec![a, b]).is_ok());
    }

    #[test]
    fn rejects_canonically_equivalent_unicode_write_scopes() {
        let composed = "src/caf\u{00e9}.rs";
        let decomposed = "src/cafe\u{0301}.rs";
        let mut a = sample("a", &[]);
        let mut b = sample("b", &[]);
        a.writes = vec![composed.into()];
        b.writes = vec![decomposed.into()];
        assert!(Graph::new(vec![a, b]).is_err());
        assert!(!distinct_paths([composed, decomposed].into_iter()));

        // Область в ASCII не должна разрешать неоднозначные имена внутри неё.
        let mut node = sample("writer", &[]);
        node.writes = vec!["src".into()];
        assert!(node.permits("src/cafe.rs"));
        assert!(!node.permits(composed));
        assert!(!node.permits(decomposed));
    }

    #[test]
    fn rejects_unordered_overlaps_but_allows_ordered_writers() {
        let mut a = sample("a", &[]);
        a.writes = vec!["src".into()];
        let mut b = sample("b", &[]);
        b.writes = vec!["src/lib.rs".into()];
        assert!(Graph::new(vec![a.clone(), b.clone()]).is_err());
        b.depends_on.push("a".into());
        b.assignee = a.assignee.clone();
        assert!(Graph::new(vec![b, a]).is_ok());
    }
}

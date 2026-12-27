//! tree-sitter codebase twin — symbol index for watch roots.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use streaming_iterator::StreamingIterator;
use tree_sitter::{Language, Parser, Query, QueryCursor};
use walkdir::WalkDir;

#[derive(Debug, thiserror::Error)]
pub enum TwinError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("parse: {0}")]
    Parse(String),
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SymbolEntry {
    pub name: String,
    pub kind: String,
    pub path: PathBuf,
    pub line: usize,
}

pub struct CodeTwin {
    symbols: HashMap<String, Vec<SymbolEntry>>,
}

impl CodeTwin {
    pub fn new() -> Self {
        Self {
            symbols: HashMap::new(),
        }
    }

    pub fn index_roots(&mut self, roots: &[PathBuf], max_files: usize) -> Result<usize, TwinError> {
        let mut count = 0;
        for root in roots {
            if !root.exists() {
                continue;
            }
            for ent in WalkDir::new(root)
                .into_iter()
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_file())
                .filter(|e| e.path().extension().is_some_and(|x| x == "rs"))
            {
                if count >= max_files {
                    break;
                }
                if self.index_file(ent.path())? {
                    count += 1;
                }
            }
        }
        Ok(count)
    }

    fn index_file(&mut self, path: &Path) -> Result<bool, TwinError> {
        let src = std::fs::read_to_string(path).map_err(TwinError::Io)?;
        if src.len() > 512_000 {
            return Ok(false);
        }
        let language: Language = tree_sitter_rust::LANGUAGE.into();
        let mut parser = Parser::new();
        parser
            .set_language(&language)
            .map_err(|e| TwinError::Parse(e.to_string()))?;
        let tree = parser
            .parse(&src, None)
            .ok_or_else(|| TwinError::Parse("tree".into()))?;
        let query_src = r#"
            (function_item name: (identifier) @name) @item
            (struct_item name: (type_identifier) @name) @item
            (enum_item name: (type_identifier) @name) @item
            (trait_item name: (type_identifier) @name) @item
        "#;
        let query =
            Query::new(&language, query_src).map_err(|e| TwinError::Parse(e.to_string()))?;
        let mut cursor = QueryCursor::new();
        let mut matches = cursor.matches(&query, tree.root_node(), src.as_bytes());
        let mut added = false;
        while let Some(m) = matches.next() {
            let mut name = String::new();
            let mut kind = "symbol".to_string();
            let mut line = 1usize;
            for cap in m.captures {
                let node = cap.node;
                let text = node.utf8_text(src.as_bytes()).unwrap_or("");
                if cap.index == 0 {
                    name = text.to_string();
                } else if cap.index == 1 {
                    kind = node.kind().to_string();
                    line = node.start_position().row + 1;
                }
            }
            if name.is_empty() {
                continue;
            }
            let entry = SymbolEntry {
                name: name.clone(),
                kind,
                path: path.to_path_buf(),
                line,
            };
            self.symbols.entry(name).or_default().push(entry);
            added = true;
        }
        Ok(added)
    }

    pub fn lookup(&self, symbol: &str) -> Vec<&SymbolEntry> {
        match self.symbols.get(symbol) {
            Some(v) => v.iter().collect(),
            None => Vec::new(),
        }
    }

    pub fn lookup_fuzzy(&self, needle: &str, limit: usize) -> Vec<&SymbolEntry> {
        let needle = needle.to_lowercase();
        let mut out = Vec::new();
        for (sym, entries) in &self.symbols {
            if sym.to_lowercase().contains(&needle) {
                for e in entries {
                    out.push(e);
                    if out.len() >= limit {
                        return out;
                    }
                }
            }
        }
        out
    }

    pub fn export_summary(&self) -> Value {
        json!({
            "symbol_count": self.symbols.len(),
            "sample": self.symbols.keys().take(8).collect::<Vec<_>>(),
        })
    }

    pub fn symbol_count(&self) -> usize {
        self.symbols.len()
    }
}

impl Default for CodeTwin {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_rust_crate() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../buttersauce-blackboard");
        if !root.exists() {
            return;
        }
        let mut twin = CodeTwin::new();
        let n = twin.index_roots(&[root], 50).unwrap();
        assert!(n > 0);
        assert!(twin.symbol_count() > 0);
    }
}

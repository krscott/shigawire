use std::io::{self, Write};

use shigawire::{embedding, index};

use super::{Memory, Options, json_list};

#[derive(clap::Args)]
pub struct Search {
    /// Quote up to 128 characters as one argument. Put -- before a query starting with a hyphen.
    query: String,
    /// Use FTS5 keyword search only. Skip MiniLM and its vector cache.
    #[arg(long)]
    keyword: bool,
    /// Maximum number of matches (1–100).
    #[arg(long, default_value_t = 10)]
    limit: u32,
    #[command(flatten)]
    options: Options,
}

impl Search {
    pub fn run(self) -> Result<(), String> {
        let selection = self.options.projects.selection()?;
        let db = crate::database()?;
        let records = if self.keyword {
            index::keyword(&db, &selection, &self.query, self.limit).map_err(|e| e.to_string())?
        } else {
            let result = index::recall(&db, &selection, &self.query, self.limit)
                .map_err(|e| e.to_string())?;
            let _ = match result.skipped {
                Ok(0) => Ok(()),
                Ok(count) => writeln!(
                    io::stderr(),
                    "warning: incomplete semantic search, skipped {count} with no MiniLM tokens"
                ),
                Err(index::vectors::Error::Embedding(embedding::Error::Empty)) => writeln!(
                    io::stderr(),
                    "warning: query has no MiniLM tokens, showing keyword results only"
                ),
                Err(error) => writeln!(
                    io::stderr(),
                    "warning: semantic search unavailable, showing keyword results only: {error}"
                ),
            };
            result.records
        };
        let memories: Vec<_> = records.iter().filter_map(Memory::from_record).collect();
        let mut out = io::stdout().lock();
        if self.options.json {
            json_list(&mut out, &memories)
        } else {
            memories.iter().enumerate().try_for_each(|(i, memory)| {
                if i > 0 {
                    writeln!(out)?;
                }
                memory.show(&mut out)
            })
        }
        .map_err(|e| format!("cannot write output: {e}"))
    }
}

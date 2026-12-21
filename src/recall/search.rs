use std::io::{self, Write};

use shigawire::index;

use super::{Memory, Options, json_list};

#[derive(clap::Args)]
pub struct Search {
    /// Quote up to 128 characters as one argument. Put -- before a query starting with a hyphen.
    query: String,
    /// Skip MiniLM and its vector cache.
    #[arg(long)]
    keyword_only: bool,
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
        let records = if self.keyword_only {
            index::keyword(&db, &selection, &self.query, self.limit).map_err(|e| e.to_string())?
        } else {
            let result = index::hybrid(&db, &selection, &self.query, self.limit)
                .map_err(|e| e.to_string())?;
            match result.skipped {
                Ok(0) => (),
                Ok(count) => eprintln!(
                    "warning: incomplete semantic search, skipped {count} memories with no MiniLM tokens"
                ),
                Err(error) => eprintln!(
                    "warning: semantic search unavailable, showing keyword results only: {error}"
                ),
            }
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

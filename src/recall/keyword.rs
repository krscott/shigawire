use std::io::{self, Write};

use shigawire::index;

use super::{Memory, Options, json_list};

#[derive(clap::Args)]
pub struct Keyword {
    /// Quote up to 128 characters as one argument. Put -- before a query starting with a hyphen.
    query: String,
    /// Use only keyword search (currently the default).
    #[arg(long)]
    keyword_only: bool,
    /// Maximum number of matches (1–100).
    #[arg(long, default_value_t = 10)]
    limit: u32,
    #[command(flatten)]
    options: Options,
}

impl Keyword {
    pub fn run(self) -> Result<(), String> {
        let selection = self.options.projects.selection()?;
        let records = index::keyword(&crate::database()?, &selection, &self.query, self.limit)
            .map_err(|e| e.to_string())?;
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

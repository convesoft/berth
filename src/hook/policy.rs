//! Classification is opt-in. The same matcher serves the hook, its fallback for a line
//! the parser cannot read, and the explanation of a command.
use super::pattern::Pattern;
use super::rules::Flags;
use crate::config::{self, CheckoutRules, Config};
use std::collections::BTreeMap;
use std::path::Path;

pub struct Patterns {
    global: Rules,
    projects: BTreeMap<String, Rules>,
}

#[derive(Default)]
pub struct Rules {
    source: String,
    skip: Vec<Pattern>,
    exclusive: Vec<Pattern>,
    shared: Vec<Pattern>,
    no_cache: Vec<Pattern>,
}

fn compile(list: &[String]) -> Vec<Pattern> {
    list.iter().filter_map(|p| Pattern::parse(p)).collect()
}

impl Patterns {
    pub fn new(cfg: &Config) -> Patterns {
        let path = config::path().unwrap_or_default().display().to_string();
        let global = Rules {
            source: path.clone(),
            skip: compile(&cfg.skip),
            exclusive: compile(&cfg.exclusive),
            shared: compile(&cfg.shared),
            no_cache: compile(&cfg.no_cache),
        };
        let projects = cfg
            .project
            .iter()
            .map(|(name, p)| {
                (
                    name.clone(),
                    Rules {
                        source: format!("{path} [project.{name}]"),
                        skip: compile(&p.skip),
                        exclusive: compile(&p.exclusive),
                        shared: compile(&p.shared),
                        no_cache: compile(&p.no_cache),
                    },
                )
            })
            .collect();
        Self { global, projects }
    }

    // @mara implements REQ-CLASSIFICATION
    pub fn classify<'a>(
        &'a self,
        name: &str,
        checkout: &'a Rules,
        matches: impl Fn(&Pattern) -> bool,
    ) -> Option<Selection<'a>> {
        let project = self
            .projects
            .get(name)
            .or_else(|| self.projects.get("default"));
        // A machine match wins over all rules provided by the checkout. Within a layer
        // a skip always wins, and an exclusive rule can refine a broad shared rule.
        for layer in [[project, Some(&self.global)], [Some(checkout), None]] {
            let find = |patterns: fn(&Rules) -> &[Pattern]| {
                layer.into_iter().flatten().find_map(|r| {
                    patterns(r).iter().find(|p| matches(p)).map(|pattern| Hit {
                        pattern,
                        source: &r.source,
                    })
                })
            };
            if let Some(hit) = find(|r| &r.skip) {
                return Some(Selection::Skip(hit));
            }
            let exclusive = find(|r| &r.exclusive);
            let no_cache = find(|r| &r.no_cache);
            let shared = if exclusive.is_none() {
                find(|r| &r.shared)
            } else {
                None
            };
            if shared.is_some() || exclusive.is_some() || no_cache.is_some() {
                return Some(Selection::Queue {
                    shared,
                    exclusive,
                    no_cache,
                });
            }
        }
        None
    }
}

impl Rules {
    // @mara implements REQ-CHECKOUT-RULES
    pub fn checkout(root: &Path) -> Result<Rules, String> {
        let file = root.join(".berth.toml");
        let p = CheckoutRules::load(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        Ok(Rules {
            source: file.display().to_string(),
            skip: compile(&p.skip),
            exclusive: compile(&p.exclusive),
            shared: compile(&p.shared),
            no_cache: compile(&p.no_cache),
        })
    }
}

pub struct Hit<'a> {
    pattern: &'a Pattern,
    source: &'a str,
}

pub enum Selection<'a> {
    Skip(Hit<'a>),
    Queue {
        shared: Option<Hit<'a>>,
        exclusive: Option<Hit<'a>>,
        no_cache: Option<Hit<'a>>,
    },
}

impl Selection<'_> {
    pub fn flags(&self) -> Option<Flags> {
        match self {
            Selection::Skip(_) => None,
            Selection::Queue {
                exclusive,
                no_cache,
                ..
            } => Some(Flags {
                exclusive: exclusive.is_some(),
                no_cache: no_cache.is_some(),
            }),
        }
    }

    pub fn explain(&self) {
        let show = |kind: &str, hit: &Hit| {
            println!(
                "Matched: {kind} = {:?}\nSource: {}",
                hit.pattern.text, hit.source
            );
        };
        match self {
            Selection::Skip(hit) => show("skip", hit),
            Selection::Queue {
                shared,
                exclusive,
                no_cache,
            } => {
                if let Some(hit) = shared {
                    show("shared", hit);
                }
                if let Some(hit) = exclusive {
                    show("exclusive", hit);
                }
                if let Some(hit) = no_cache {
                    show("no_cache", hit);
                }
            }
        }
    }
}

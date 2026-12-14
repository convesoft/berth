//! Observations collected only by `berth explain`, in shell traversal order.
use super::analyze::Decision;
use super::policy::Selection;
use super::rules::Chain;
use super::shell::Word;
use crate::ui::{Format, Tone, clean, style};
use serde::Serialize;
use serde_json::json;

#[derive(Default)]
pub(super) struct Trace {
    steps: Vec<Step>,
    pub decision: Option<&'static str>,
    pub warnings: Vec<String>,
}

#[derive(Default, Serialize)]
struct Step {
    // The fallback matcher has no parsed words.
    command: Option<String>,
    prefix: Option<String>,
    reason: Option<&'static str>,
    project: Option<String>,
    #[serde(skip)]
    first_in_dir: bool,
    matches: Vec<Rule>,
}

#[derive(Serialize)]
struct Rule {
    kind: &'static str,
    pattern: String,
    source: String,
}

impl Trace {
    pub fn begin(&mut self, words: &[Word], chain: &Chain) {
        let text: Vec<_> = words.iter().map(|w| w.text.as_str()).collect();
        let mut step = Step {
            command: Some(text.join(" ")),
            ..Step::default()
        };
        if chain.bypass || chain.empty {
            self.decision = Some("unchanged");
            step.reason = Some(if chain.bypass {
                "BERTH_BYPASS=1"
            } else {
                "No command to wrap"
            });
        } else if let Some(berth) = &chain.berth {
            self.decision = Some("already wrapped");
            step.prefix = Some(format!("berth{}", berth.flags.text()));
        }
        self.steps.push(step);
    }

    pub fn fallback(&mut self) {
        self.steps.push(Step::default());
    }

    pub fn record(&mut self, project: &str, first: bool, selection: Option<&Selection>) {
        let Some(step) = self.steps.last_mut() else {
            return;
        };
        step.project = Some(project.to_owned());
        step.first_in_dir |= first;
        if let Some(selection) = selection {
            if matches!(selection, Selection::Skip(_)) {
                self.decision = Some("skip");
            }
            selection.for_each_match(|kind, pattern, source| {
                step.matches.push(Rule {
                    kind,
                    pattern: pattern.to_owned(),
                    source: source.to_owned(),
                });
            });
        }
    }

    pub fn print(self, format: Format, command: &str, outcome: Decision) {
        let mode = self.decision.unwrap_or("unchanged");
        let (decision, reason, rewrite) = match &outcome {
            Decision::Pass => (
                mode,
                self.decision.is_none().then_some("No matching rule"),
                None,
            ),
            Decision::Rewrite { command, .. } => (mode, None, Some(command)),
            Decision::Refuse { reason } => ("refuse", Some(reason.as_str()), None),
        };
        if format == Format::Json {
            let report = json!({
                "command": command,
                "decision": decision,
                "reason": reason,
                "rewrite": rewrite,
                "steps": self.steps,
                "warnings": self.warnings,
            });
            println!("{report}");
            return;
        }
        let terminal = format == Format::Terminal;
        let row = |label: &str, text: &str, tone| {
            if terminal {
                for (i, line) in text.lines().enumerate() {
                    let key = if i == 0 { label } else { "" };
                    println!("{key:<17}{}", style(tone, line));
                }
            } else {
                println!("{label}: {text}");
            }
        };
        for warning in self.warnings {
            let warning = if terminal { clean(warning) } else { warning };
            eprintln!("berth: {warning}");
        }
        for (i, step) in self.steps.iter().enumerate() {
            if terminal && i > 0 {
                println!();
            }
            if let Some(text) = &step.command {
                row("Command", text, Tone::Bold);
            }
            if let Some(prefix) = &step.prefix {
                row("Existing prefix", prefix, Tone::Dim);
            }
            if let Some(reason) = step.reason {
                row("Reason", reason, Tone::Dim);
            }
            if let Some(project) = &step.project
                && (terminal || step.first_in_dir)
            {
                row("Project", project, Tone::Bold);
            }
            for rule in &step.matches {
                row(
                    "Matched",
                    &format!("{} = {:?}", rule.kind, rule.pattern),
                    Tone::Bold,
                );
                row("Source", &rule.source, Tone::Dim);
            }
        }
        if terminal {
            println!();
        }
        if let Some(reason) = reason
            && matches!(outcome, Decision::Pass)
        {
            row("Reason", reason, Tone::Dim);
        }
        let tone = match decision {
            "refuse" => Tone::Bad,
            "exclusive" | "shared and exclusive" => Tone::Warn,
            "shared" => Tone::Good,
            _ => Tone::Dim,
        };
        row("Decision", decision, tone);
        if let Decision::Refuse { reason } = &outcome {
            row("Reason", reason, Tone::Warn);
        }
        if let Some(rewrite) = rewrite {
            row("Rewrite", rewrite, Tone::Accent);
        }
    }
}

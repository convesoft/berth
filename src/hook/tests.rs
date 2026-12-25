//! The analysis as a table of commands and expected answers, rendered for every harness.

use super::analyze::{Context, Decision, analyze};
use super::policy::Patterns;
use super::{Harness, antigravity_cwd, context, render, render_antigravity, session_note};
use crate::config::Config;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const CONFIG: &str = r#"
skip = ["scripts/verify.sh check", "* {--help,-h,--version,-V}"]
shared = [
    "tools/build-all", "status", "cargo {build,check,test,clippy}", "pnpm {test,build}",
    "nx {test,run-many,affected}", "tsc", "jest", "npm {build,test}", "yarn lint",
    "bun test", "vitest run", "make",
]

[project.default]
exclusive = ["hyperfine", "cargo bench", "xargs --exclusive-test"]
no_cache = ["scripts/cold-build.sh"]

[project.mara]
exclusive = ["cargo test --release", "cargo nextest run --release", "time cargo affected", "cargo build --release"]
heavy = ["scripts/verify.sh"]
no_cache = ["cargo build", "scripts/cold-build.sh", "uninstall"]
"#;

const MARA: &str = "/src/mara";
const APP: &str = "/work/app";
const SELF: &str = "/opt/berth/bin/berth";

#[derive(Debug)]
enum Expect {
    Pass,
    Rewrite(&'static str),
    /// The refusal reason contains this text (the example, where there is one).
    Refuse(&'static str),
}
use Expect::*;

fn project_of(dir: &Path) -> (String, Option<PathBuf>) {
    let name = if dir.starts_with(MARA) {
        "mara"
    } else {
        "misc"
    };
    (name.into(), None)
}

fn decide_with(prefix: &str, self_path: &str, cwd: &str, command: &str) -> Decision {
    let cfg: Config = toml::from_str(CONFIG).unwrap();
    let patterns = Patterns::new(&cfg);
    let cx = Context {
        patterns: &patterns,
        cwd: PathBuf::from(cwd),
        home: Some(PathBuf::from("/home/me")),
        project_of: &project_of,
        trace: None,
        prefix: prefix.to_owned().into(),
        self_path: Some(self_path.into()),
    };
    analyze(&cx, command)
}

fn decide(cwd: &str, command: &str) -> Decision {
    decide_with("berth", SELF, cwd, command)
}

#[rustfmt::skip]
const TABLE: &[(&str, &str, Expect)] = &[
    // Point 3: wrappers and shell structure.
    (APP, "cargo test", Rewrite("berth cargo test")),
    (APP, "timeout 600 cargo test", Rewrite("berth timeout 600 cargo test")),
    (APP, "env A=1 cargo test", Rewrite("berth env A=1 cargo test")),
    (APP, "A=1 B=2 cargo test", Rewrite("A=1 B=2 berth cargo test")),
    (APP, "nice -n 10 cargo build", Rewrite("berth nice -n 10 cargo build")),
    (APP, "timeout \"$T\" cargo test", Rewrite("berth timeout \"$T\" cargo test")),
    (APP, "env PATH=\"$PWD/bin:$PATH\" cargo test", Rewrite("berth env PATH=\"$PWD/bin:$PATH\" cargo test")),
    (APP, "cd x && cargo test", Rewrite("cd x && berth cargo test")),
    (APP, "cargo build && cargo test", Rewrite("berth cargo build && berth cargo test")),
    (APP, "cargo test 2>&1 | tail -n 20", Rewrite("berth cargo test 2>&1 | tail -n 20")),
    (APP, "cd x && cargo test | tail", Rewrite("cd x && berth cargo test | tail")),
    (APP, "time cargo build", Rewrite("time berth cargo build")),
    (APP, "time -p cargo build 2>&1 | tail -3", Rewrite("time -p berth cargo build 2>&1 | tail -3")),
    (APP, "(cd x && pnpm test)", Rewrite("(cd x && berth pnpm test)")),
    (APP, "{ cargo build; cargo test; }", Rewrite("{ berth cargo build; berth cargo test; }")),
    (APP, "bash -c 'cargo test'", Rewrite("berth bash -c 'cargo test'")),
    (APP, "sh -lc \"cd x && cargo test -- \\\"a b\\\"\"", Rewrite("berth sh -lc \"cd x && cargo test -- \\\"a b\\\"\"")),
    (APP, "bash -c 'for c in a b; do cargo test -p $c; done'", Rewrite("berth bash -c 'for c in a b; do cargo test -p $c; done'")),
    (APP, "command cargo test", Rewrite("command berth cargo test")),
    (APP, "exec cargo test", Rewrite("exec berth cargo test")),
    (APP, "! cargo test", Rewrite("! berth cargo test")),
    (APP, "~/.cargo/bin/cargo test", Rewrite("berth ~/.cargo/bin/cargo test")),
    (APP, "/usr/bin/cargo build --release", Rewrite("berth /usr/bin/cargo build --release")),
    (APP, "./node_modules/.bin/nx test app", Rewrite("berth ./node_modules/.bin/nx test app")),
    (APP, "cargo fmt\ncargo clippy -- -D warnings\necho done\n", Rewrite("cargo fmt\nberth cargo clippy -- -D warnings\necho done\n")),
    (APP, "# check first\ncargo check # all crates", Rewrite("# check first\nberth cargo check # all crates")),
    (APP, "car\"go\" test -- 'a b' \"c \\\"d\\\"\"", Rewrite("berth car\"go\" test -- 'a b' \"c \\\"d\\\"\"")),
    (APP, "cargo test \\\n  -p x", Rewrite("berth cargo test \\\n  -p x")),
    (APP, ">log 2>&1 cargo test", Rewrite(">log 2>&1 berth cargo test")),
    (APP, "nohup cargo build > build.log 2>&1 &", Rewrite("berth nohup cargo build > build.log 2>&1 &")),
    (APP, "cargo test -p \"$(basename \"$PWD\")\"", Rewrite("berth cargo test -p \"$(basename \"$PWD\")\"")),
    (APP, "git commit -m \"$(cat <<'EOF'\nfix: make cargo test pass\nEOF\n)\" && cargo test", Rewrite("git commit -m \"$(cat <<'EOF'\nfix: make cargo test pass\nEOF\n)\" && berth cargo test")),
    (APP, "cat > x.sh <<EOF\ncargo test\nEOF\ncargo build", Rewrite("cat > x.sh <<EOF\ncargo test\nEOF\nberth cargo build")),
    (APP, "if [ -f x ]; then echo; fi; cargo test", Rewrite("if [ -f x ]; then echo; fi; berth cargo test")),
    // `((` opens nested subshells unless an adjacent `))` closes it.
    (APP, "((cargo test) || true)", Rewrite("((berth cargo test) || true)")),
    (APP, "((cargo test); echo done)", Rewrite("((berth cargo test); echo done)")),
    (APP, "((cargo test) && (cargo build))", Rewrite("((berth cargo test) && (berth cargo build))")),
    (APP, "((cargo test) )", Rewrite("((berth cargo test) )")),
    (APP, "((cargo test)\n)", Rewrite("((berth cargo test)\n)")),
    (APP, "((cargo test) \\\n)", Rewrite("((berth cargo test) \\\n)")),
    (APP, "((cargo test) # it's\n)", Rewrite("((berth cargo test) # it's\n)")),
    (APP, "(((cargo test) | cat) | (cat))", Rewrite("(((berth cargo test) | cat) | (cat))")),
    (APP, "((echo ')'); cargo test)", Rewrite("((echo ')'); berth cargo test)")),
    (APP, "((echo \\)); cargo test)", Rewrite("((echo \\)); berth cargo test)")),
    (APP, "((case x in x) cargo test;; esac) )", Refuse("((case x in x) berth cargo test;; esac) )")),
    (APP, "bash -c '((cargo test) || true)'", Rewrite("berth bash -c '((cargo test) || true)'")),
    (APP, "f() ((cargo test) ); f", Refuse("f() ((berth cargo test) ); f")),
    (APP, "echo $((cargo test) | cat)", Refuse("echo $((berth cargo test) | cat)")),
    (APP, "echo \"$((cargo test) | (cat))\"", Refuse("echo \"$((berth cargo test) | (cat))\"")),
    (APP, "x=$(((cargo test) | cat) | (cat))", Refuse("x=$(((berth cargo test) | cat) | (cat))")),
    // Real arithmetic runs nothing.
    (APP, "((i++)); cargo test", Rewrite("((i++)); berth cargo test")),
    (APP, "(((1+1)*(2+3))); cargo test", Rewrite("(((1+1)*(2+3))); berth cargo test")),
    (APP, "echo $((1+2)) $(( (1+2)*3 )) $((16#ff)) $((1 << 2)); cargo test", Rewrite("echo $((1+2)) $(( (1+2)*3 )) $((16#ff)) $((1 << 2)); berth cargo test")),
    (APP, "for ((i=0;i<3;i++)); do echo $i; done; cargo test", Rewrite("for ((i=0;i<3;i++)); do echo $i; done; berth cargo test")),
    (APP, "for ((i=0; i<(1+2); i++)); do cargo test; done", Refuse("for ((i=0; i<(1+2); i++)); do berth cargo test; done")),
    (APP, "((cargo test)); echo $((cargo test))", Pass),
    // Substitutions run wherever bash expands them.
    (APP, "(( $(cargo test) > 1 ))", Refuse("(( $(berth cargo test) > 1 ))")),
    (APP, "echo $(( 1 + `cargo test` ))", Refuse("echo $(( 1 + `berth cargo test` ))")),
    (APP, "for ((i=0; i<$(cargo test); i++)); do :; done", Refuse("for ((i=0; i<$(berth cargo test); i++)); do :; done")),
    (APP, "echo $[ $(cargo test) + 1 ]", Refuse("echo $[ $(berth cargo test) + 1 ]")),
    (APP, "x=($(cargo test) `cargo build`)", Refuse("x=($(berth cargo test) `berth cargo build`)")),
    (APP, "x=(<(cargo test))", Refuse("x=(<(berth cargo test))")),
    (APP, "cat <<EOF\nit's $(cargo test)\nEOF", Refuse("cat <<EOF\nit's $(berth cargo test)\nEOF")),
    (APP, "{ cat; } <<EOF\n`cargo test`\nEOF", Refuse("{ cat; } <<EOF\n`berth cargo test`\nEOF")),
    (APP, "cat <<EOF\n$(cargo test 'open)\nEOF", Refuse("for example `berth cargo test …`")),
    (APP, "cat <<EOF\nFixes `#12`.\nEOF\ncargo test", Rewrite("cat <<EOF\nFixes `#12`.\nEOF\nberth cargo test")),
    (APP, "echo `cat <<EOF\n$(\nEOF\n`; cargo test", Refuse("for example `berth cargo test …`")),
    (APP, "echo $(cat <<EOF)\ncargo test", Refuse("for example `berth cargo test …`")),
    (APP, "cat <<EOF $(echo\necho)\nx\nEOF\ncargo test", Rewrite("cat <<EOF $(echo\necho)\nx\nEOF\nberth cargo test")),
    // The outer shell and the one that reads the body both see this command: one prefix.
    (APP, "bash <<EOF\necho $(cargo test)\nEOF", Refuse("bash <<EOF\necho $(berth cargo test)\nEOF")),
    (APP, "cat <<E\\\nOF\n$(cargo test)\nEOF", Refuse("cat <<E\\\nOF\n$(berth cargo test)\nEOF")),
    (APP, "(( counts['`']++ )); echo $(( counts['${'] )); cargo test", Rewrite("(( counts['`']++ )); echo $(( counts['${'] )); berth cargo test")),
    // Between double quotes and in a here-document, single quotes in a default value hide nothing.
    (APP, "cat <<EOF\n${x:-'$(cargo test)'}\nEOF", Refuse("cat <<EOF\n${x:-'$(berth cargo test)'}\nEOF")),
    (APP, "echo \"${x[1]+'$(cargo test)'}\"", Refuse("echo \"${x[1]+'$(berth cargo test)'}\"")),
    (APP, "echo \"${x:-'$(date '+%Y')'}\"; cargo test", Rewrite("echo \"${x:-'$(date '+%Y')'}\"; berth cargo test")),
    (APP, "cat <<EOF\n${x:-'`date '+%Y'`'}\nEOF\ncargo test", Rewrite("cat <<EOF\n${x:-'`date '+%Y'`'}\nEOF\nberth cargo test")),
    (APP, "echo \"${x:-'}\"' $y '}\"'}\"; cargo test", Rewrite("echo \"${x:-'}\"' $y '}\"'}\"; berth cargo test")),
    (APP, "echo \"${x:-'$y}\"'}\"; cargo test", Rewrite("echo \"${x:-'$y}\"'}\"; berth cargo test")),
    (APP, "echo \"${n['`']:-0} ${n['${']+a}\"; cargo test", Rewrite("echo \"${n['`']:-0} ${n['${']+a}\"; berth cargo test")),
    (APP, "cat <<EOF\n${n['$(']:-0}\nEOF\ncargo test", Rewrite("cat <<EOF\n${n['$(']:-0}\nEOF\nberth cargo test")),
    (APP, "echo \"${n['$(cargo test)']:-0}\"", Pass),
    (APP, "echo \"${n[']']:-'$(cargo test)'}\"", Refuse("echo \"${n[']']:-'$(berth cargo test)'}\"")),
    (APP, "echo \"${n[m[0]]:-'$(cargo test)'}\"", Refuse("echo \"${n[m[0]]:-'$(berth cargo test)'}\"")),
    (APP, "echo $! $# $? ${!} ${#} ${?} ${-} ${#n[@]} ${!n[@]} \"${!-'$y'}\"; cargo test", Rewrite("echo $! $# $? ${!} ${#} ${?} ${-} ${#n[@]} ${!n[@]} \"${!-'$y'}\"; berth cargo test")),
    (APP, "echo ${x:-'$(cargo test)'}", Pass),
    (APP, "echo \"${x#'$(cargo test)'}\"", Pass),
    (APP, "echo \"${x//'`'/} ${x%$'\\n'}\"; cargo test", Rewrite("echo \"${x//'`'/} ${x%$'\\n'}\"; berth cargo test")),
    // Only `${` nests: a lone brace is text.
    (APP, "cat <<EOF\n${x/{/y} ${x:-{a}\nEOF\ncargo test", Rewrite("cat <<EOF\n${x/{/y} ${x:-{a}\nEOF\nberth cargo test")),
    (APP, "echo ${x:-{a,b}} ${x:-${y:-{}}; cargo test", Rewrite("echo ${x:-{a,b}} ${x:-${y:-{}}; berth cargo test")),
    (APP, "echo \"costs 5$\" \"a $' b\"; cargo test", Rewrite("echo \"costs 5$\" \"a $' b\"; berth cargo test")),
    (APP, "cat <<'EOF'\n$(cargo test)\nEOF", Pass),
    (APP, "cat <<EOF\n\\$(cargo test) it's \"\nEOF", Pass),
    (APP, "time -- cargo test", Rewrite("time -- berth cargo test")),
    (APP, "time -p -- cargo test", Rewrite("time -p -- berth cargo test")),
    // The Node world.
    (APP, "pnpm test", Rewrite("berth pnpm test")),
    (APP, "pnpm --filter app build", Rewrite("berth pnpm --filter app build")),
    (APP, "pnpm nx test app", Rewrite("berth pnpm nx test app")),
    (APP, "pnpm exec tsc --noEmit", Rewrite("berth pnpm exec tsc --noEmit")),
    (APP, "npx jest --ci", Rewrite("berth npx jest --ci")),
    (APP, "npm run build", Rewrite("berth npm run build")),
    (APP, "yarn lint", Rewrite("berth yarn lint")),
    (APP, "bun test", Rewrite("berth bun test")),
    (APP, "nx run-many -t build test", Rewrite("berth nx run-many -t build test")),
    (APP, "nx affected -t lint", Rewrite("berth nx affected -t lint")),
    (APP, "tsc --noEmit -p .", Rewrite("berth tsc --noEmit -p .")),
    (APP, "vitest run", Rewrite("berth vitest run")),
    (APP, "make -j8 all", Rewrite("berth make -j8 all")),
    (APP, "tools/build-all --fast", Rewrite("berth tools/build-all --fast")),
    // Cheap commands pass unchanged.
    (APP, "cargo --version", Pass),
    (APP, "cargo fmt --all", Pass),
    (APP, "cargo metadata --format-version 1", Pass),
    (APP, "cargo tree -p x", Pass),
    (APP, "cargo build --help", Pass),
    (APP, "git status && git log --oneline -3", Pass),
    (APP, "git commit -m 'make cargo test pass'", Pass),
    (APP, "echo cargo test", Pass),
    (APP, "grep -rn 'cargo test' .", Pass),
    (APP, "pnpm install", Pass),
    (APP, "pnpm add -D vitest", Pass),
    (APP, "pnpm dev", Pass),
    (APP, "nx show projects", Pass),
    (APP, "pnpm nx format:check --all", Pass),
    (APP, "npx prettier --check .", Pass),
    (APP, "command -v cargo", Pass),
    (APP, "$CARGO test", Pass),
    (APP, "cat <<EOF > run.sh\ncargo test\nEOF", Pass),
    (APP, "echo 'unbalanced", Pass),
    (APP, "", Pass),
    // Point 4: refusals, with an example built from the command.
    (APP, "for p in a b; do cargo test -p $p; done", Refuse("for p in a b; do berth cargo test -p $p; done")),
    (APP, "while true; do make; done", Refuse("while true; do berth make; done")),
    (APP, "if cargo check; then echo ok; fi", Refuse("if berth cargo check; then echo ok; fi")),
    (APP, "case $1 in t) cargo test;; esac", Refuse("case $1 in t) berth cargo test;; esac")),
    (APP, "f() { cargo build; }; f", Refuse("f() { berth cargo build; }; f")),
    (APP, "echo \"$(cargo build 2>&1)\"", Refuse("echo \"$(berth cargo build 2>&1)\"")),
    (APP, "echo `make`", Refuse("echo `berth make`")),
    (APP, "diff <(cargo test) x", Refuse("diff <(berth cargo test) x")),
    (APP, "ls | xargs -n1 cargo test -p", Refuse("ls | berth xargs -n1 cargo test -p")),
    (APP, "find . -name Cargo.toml -execdir cargo test \\;", Refuse("berth find . -name Cargo.toml -execdir cargo test \\;")),
    (APP, "bash <<'EOF'\ncargo test\nEOF", Refuse("bash <<'EOF'\nberth cargo test\nEOF")),
    (APP, "cat <<EOF | sh\nnpm test\nEOF", Refuse("cat <<EOF | sh\nberth npm test\nEOF")),
    (APP, "cargo build && for x in a; do cargo test; done", Refuse("berth cargo build && for x in a; do berth cargo test; done")),
    (APP, "eval 'cargo test'", Refuse("through `eval`")),
    (APP, "cargo test 'unbalanced", Refuse("for example `berth cargo test …`")),
    // Point 5: already prefixed or bypassed.
    (APP, "berth cargo test", Pass),
    (APP, "/opt/berth/bin/berth cargo test", Pass),
    (APP, "berth -- cargo test", Pass),
    (APP, "berth bash -c 'cargo test'", Pass),
    (APP, "timeout 600 berth cargo test", Pass),
    (APP, "bash -c 'berth cargo test'", Pass),
    (APP, "for p in a b; do berth cargo test -p $p; done", Pass),
    (APP, "xargs --exclusive-test cargo test", Refuse("berth --exclusive xargs --exclusive-test cargo test")),
    (APP, "cargo test 'oops && echo --help", Refuse("berth cargo test")),
    (APP, "ls | berth xargs -n1 cargo test -p", Pass),
    (APP, "BERTH_BYPASS=1 cargo test", Pass),
    (APP, "env BERTH_BYPASS=1 cargo test", Pass),
    // Point 6: measurements of the project of the directory.
    (MARA, "cargo test --package mara --test performance --release --locked", Rewrite("berth --exclusive cargo test --package mara --test performance --release --locked")),
    (MARA, "cargo test --workspace --locked", Rewrite("berth cargo test --workspace --locked")),
    (MARA, "timeout 900 cargo test --release", Rewrite("berth --exclusive timeout 900 cargo test --release")),
    (MARA, "bash -c 'cargo test --release'", Rewrite("berth --exclusive bash -c 'cargo test --release'")),
    (MARA, "time cargo affected status", Rewrite("time berth --exclusive cargo affected status")),
    (APP, "cd /src/mara && cargo test --release", Rewrite("cd /src/mara && berth --exclusive cargo test --release")),
    (APP, "cd ../../src/mara && cargo test --release", Rewrite("cd ../../src/mara && berth --exclusive cargo test --release")),
    (APP, "(cd /src/mara && cargo test --release) && cargo test --release", Rewrite("(cd /src/mara && berth --exclusive cargo test --release) && berth cargo test --release")),
    (MARA, "berth cargo test --release", Rewrite("berth --exclusive cargo test --release")),
    (MARA, "timeout 5 berth -- cargo nextest run --release", Rewrite("timeout 5 berth --exclusive -- cargo nextest run --release")),
    (MARA, "berth -x cargo test --release", Pass),
    (MARA, "berth --exclusive cargo test --release", Pass),
    (MARA, "for i in 1 2; do berth cargo test --release; done", Refuse("for i in 1 2; do berth --exclusive cargo test --release; done")),
    (MARA, "scripts/verify.sh full", Rewrite("berth scripts/verify.sh full")),
    (MARA, "bash scripts/verify.sh full", Rewrite("berth bash scripts/verify.sh full")),
    (MARA, "scripts/verify.sh check /tmp/e", Pass),
    (MARA, "hyperfine 'cargo run'", Pass),
    (APP, "hyperfine 'cargo run'", Rewrite("berth --exclusive hyperfine 'cargo run'")),
    (APP, "cargo bench", Rewrite("berth --exclusive cargo bench")),
    (APP, "scripts/verify.sh full", Pass),
    (APP, "hyperfine --version || true", Pass),
    (MARA, "cargo test --release --help", Pass),
    (MARA, "cargo test --release -- --help", Rewrite("berth --exclusive cargo test --release -- --help")),
    // Cold builds: `no_cache` patterns of the project, alone and together with `exclusive`.
    (MARA, "cargo build", Rewrite("berth --no-cache cargo build")),
    (MARA, "cargo build --release", Rewrite("berth --exclusive --no-cache cargo build --release")),
    (MARA, "timeout 900 cargo build -p mara", Rewrite("berth --no-cache timeout 900 cargo build -p mara")),
    (MARA, "time cargo build", Rewrite("time berth --no-cache cargo build")),
    (MARA, "bash -c 'cargo build'", Rewrite("berth --no-cache bash -c 'cargo build'")),
    (MARA, "scripts/cold-build.sh", Rewrite("berth --no-cache scripts/cold-build.sh")),
    (MARA, "scripts/cold-build.sh --help", Pass),
    (MARA, "cargo build --help", Pass),
    (APP, "./scripts/cold-build.sh --all", Rewrite("berth --no-cache ./scripts/cold-build.sh --all")),
    (APP, "cargo build --release", Rewrite("berth cargo build --release")),
    (APP, "cd /src/mara && cargo build", Rewrite("cd /src/mara && berth --no-cache cargo build")),
    // An existing prefix gets the flags it lacks, after the ones it has.
    (MARA, "berth cargo build", Rewrite("berth --no-cache cargo build")),
    (MARA, "berth cargo build --release", Rewrite("berth --exclusive --no-cache cargo build --release")),
    (MARA, "berth --exclusive cargo build --release", Rewrite("berth --exclusive --no-cache cargo build --release")),
    (MARA, "berth -x cargo build --release", Rewrite("berth -x --no-cache cargo build --release")),
    (MARA, "berth --no-cache cargo test --release", Rewrite("berth --no-cache --exclusive cargo test --release")),
    (MARA, "berth --no-cache cargo build --release", Rewrite("berth --no-cache --exclusive cargo build --release")),
    (MARA, "berth -- cargo build", Rewrite("berth --no-cache -- cargo build")),
    (MARA, "timeout 5 berth cargo build", Rewrite("timeout 5 berth --no-cache cargo build")),
    (MARA, "/opt/berth/bin/berth cargo build", Rewrite("/opt/berth/bin/berth --no-cache cargo build")),
    (MARA, "berth --no-cache cargo build", Pass),
    (MARA, "berth --no-cache -x cargo build --release", Pass),
    (MARA, "berth -x --no-cache -- cargo build --release", Pass),
    (MARA, "berth --no-cache cargo test --workspace", Pass),
    (APP, "berth --no-cache cargo test", Pass),
    // `BERTH_NO_CACHE=1` where `berth` sees it counts as `--no-cache`.
    (MARA, "BERTH_NO_CACHE=1 cargo build", Rewrite("BERTH_NO_CACHE=1 berth cargo build")),
    (MARA, "BERTH_NO_CACHE=1 cargo build --release", Rewrite("BERTH_NO_CACHE=1 berth --exclusive cargo build --release")),
    (MARA, "BERTH_NO_CACHE=1 berth cargo build", Pass),
    (MARA, "env BERTH_NO_CACHE=1 berth cargo build", Pass),
    (MARA, "env BERTH_NO_CACHE=1 cargo build", Rewrite("berth --no-cache env BERTH_NO_CACHE=1 cargo build")),
    (MARA, "BERTH_NO_CACHE=0 cargo build", Rewrite("BERTH_NO_CACHE=0 berth --no-cache cargo build")),
    // Refusals show the flags in the example.
    (MARA, "for i in 1 2; do berth cargo build --release; done", Refuse("for i in 1 2; do berth --exclusive --no-cache cargo build --release; done")),
    (MARA, "echo \"$(cargo build 2>&1)\"", Refuse("echo \"$(berth --no-cache cargo build 2>&1)\"")),
    (MARA, "cargo build 'unbalanced", Refuse("for example `berth --no-cache cargo build …`")),
    // A program named like a berth subcommand runs as `berth -- <program>`; `berth status`
    // itself is the subcommand and stays as it is.
    (APP, "status", Rewrite("berth -- status")),
    (APP, "A=1 status --all", Rewrite("A=1 berth -- status --all")),
    (APP, "exec status", Rewrite("exec berth -- status")),
    (APP, "timeout 60 status", Rewrite("berth timeout 60 status")),
    (APP, "./status", Rewrite("berth ./status")),
    (MARA, "uninstall", Rewrite("berth --no-cache -- uninstall")),
    (MARA, "berth -- uninstall", Rewrite("berth --no-cache -- uninstall")),
    (APP, "berth -- status", Pass),
    (MARA, "berth --no-cache -- uninstall", Pass),
    (APP, "berth status", Pass),
    (MARA, "berth uninstall --dry-run", Pass),
    (APP, "for i in 1; do status; done", Refuse("for i in 1; do berth -- status; done")),
    (APP, "status 'unbalanced", Refuse("for example `berth -- status unbalanced …`")),
];

fn check(cwd: &str, command: &str, expect: &Expect, decision: &Decision) {
    match (expect, decision) {
        (Pass, Decision::Pass) => {}
        (Rewrite(want), Decision::Rewrite { command: got, .. }) => {
            assert_eq!(got, want, "rewrite of {command:?} in {cwd}");
        }
        (Refuse(want), Decision::Refuse { reason }) => {
            assert!(
                reason.contains(want),
                "{command:?}: {want:?} not in {reason:?}"
            );
            assert!(reason.starts_with("berth: "), "{reason}");
        }
        _ => panic!("{command:?} in {cwd}: expected {expect:?}, got {decision:?}"),
    }
}

// @mara verifies REQ-REWRITE
#[test]
fn table() {
    for (cwd, command, expect) in TABLE {
        let decision = decide(cwd, command);
        check(cwd, command, expect, &decision);
        if let Decision::Rewrite {
            command: rewritten,
            exclusive,
            no_cache,
            ..
        } = &decision
        {
            let added =
                |flag: &str| rewritten.matches(flag).count() > command.matches(flag).count();
            assert_eq!(*exclusive, added("--exclusive"), "{command:?}");
            assert_eq!(*no_cache, added("--no-cache"), "{command:?}");
            // Idempotent: the rewritten command passes.
            assert_eq!(
                decide(cwd, rewritten),
                Decision::Pass,
                "again: {rewritten:?}"
            );
        }
    }
}

#[test]
fn table_in_both_formats() {
    let input = json!({
        "command": "",
        "description": "Run the tests",
        "timeout": 600000,
        "run_in_background": false,
    });
    for (cwd, command, expect) in TABLE {
        let decision = decide(cwd, command);
        let mut tool_input = input.clone();
        tool_input["command"] = Value::from(*command);
        let event = json!({
            "session_id": "s",
            "cwd": cwd,
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": tool_input,
        });
        for (harness, first) in [
            (Harness::Claude, true),
            (Harness::Claude, false),
            (Harness::Codex, true),
            (Harness::Codex, false),
        ] {
            let out = render(harness, &event, &decision, &context(&decision, first));
            let Some(out) = out else {
                assert!(matches!(expect, Pass), "{command:?}: no output");
                continue;
            };
            let o = &out["hookSpecificOutput"];
            assert_eq!(o["hookEventName"], "PreToolUse");
            let said = o["additionalContext"].as_str().unwrap();
            assert!(said.contains("berth"));
            if let Decision::Rewrite {
                exclusive,
                no_cache,
                ..
            } = decision
            {
                // The note names exactly the flags that the hook added.
                let lead = said.split(". ").next().unwrap();
                assert_eq!(
                    lead.contains("--exclusive"),
                    exclusive,
                    "{command:?}: {said}"
                );
                assert_eq!(lead.contains("--no-cache"), no_cache, "{command:?}: {said}");
            }
            match expect {
                Rewrite(want) => {
                    let input = &o["updatedInput"];
                    assert_eq!(input["command"], *want);
                    assert_eq!(input["description"], "Run the tests");
                    assert_eq!(input["timeout"], 600000);
                    assert_eq!(input["run_in_background"], false);
                    match harness {
                        Harness::Claude => assert!(o.get("permissionDecision").is_none()),
                        Harness::Codex => assert_eq!(o["permissionDecision"], "allow"),
                        Harness::Antigravity => unreachable!("render_antigravity answers it"),
                    }
                }
                Refuse(want) => {
                    assert_eq!(o["permissionDecision"], "deny");
                    assert!(
                        o["permissionDecisionReason"]
                            .as_str()
                            .unwrap()
                            .contains(want)
                    );
                    assert!(o.get("updatedInput").is_none());
                }
                Pass => panic!("{command:?}: unexpected output {out}"),
            }
        }
    }
}

#[test]
fn table_in_antigravity_format() {
    for (cwd, command, expect) in TABLE {
        let decision = decide(cwd, command);
        let out = render_antigravity(&decision);
        match (expect, out) {
            (Pass, None) => {}
            (Rewrite(want), Some(out)) => {
                assert_eq!(
                    out,
                    json!({"decision": "ask", "overwrite": {"CommandLine": want}}),
                    "{command:?}"
                );
            }
            (Refuse(want), Some(out)) => {
                assert_eq!(out["decision"], "deny", "{command:?}");
                assert_eq!(out.as_object().unwrap().len(), 2, "{out}");
                let reason = out["reason"].as_str().unwrap();
                assert!(
                    reason.contains(want),
                    "{command:?}: {want:?} not in {reason:?}"
                );
                // The reason is all the model reads, so it carries the short explanation.
                for needle in ["machine busy, retry later", "BERTH_BYPASS=1", "position"] {
                    assert!(reason.contains(needle), "{needle} missing in {reason}");
                }
            }
            (_, out) => panic!("{command:?} in {cwd}: expected {expect:?}, got {out:?}"),
        }
    }
}

#[test]
fn antigravity_commands_run_in_their_own_cwd_else_the_agents() {
    let event = |args: Value, cwd: Option<&str>, workspaces: &[&str]| {
        let mut event = json!({
            "hookEventName": "PreToolUse",
            "workspacePaths": workspaces,
            "toolCall": {"name": "run_command", "args": args},
        });
        if let Some(cwd) = cwd {
            event["cwd"] = cwd.into();
        }
        antigravity_cwd(&event)
    };
    let command = |cwd: Value| json!({"CommandLine": "cargo test", "Cwd": cwd});
    let path = |p: &str| Some(PathBuf::from(p));
    assert_eq!(event(command("/a".into()), Some("/b"), &["/c"]), path("/a"));
    assert_eq!(
        event(command("x".into()), Some("/b"), &["/c"]),
        path("/b/x")
    );
    assert_eq!(event(command("".into()), Some("/b"), &["/c"]), path("/b"));
    assert_eq!(event(command(Value::Null), None, &["/c", "/d"]), path("/c"));
    assert_eq!(
        event(json!({"CommandLine": "x"}), Some(""), &["/c"]),
        path("/c")
    );
    assert_eq!(event(json!({"CommandLine": "x"}), None, &[]), None);
    assert_eq!(event(command("/a".into()), None, &[]), path("/a"));
}

#[test]
fn antigravity_session_note_explains_what_the_agent_cannot_see() {
    let note = session_note();
    for needle in [
        "A pre-tool hook changed the arguments of this tool call before it ran. Changed: \
         CommandLine.",
        "`berth --exclusive`",
        "stderr",
        "position 2 in the queue",
        "75",
        "machine busy, retry later",
        "`berth --no-cache <command>`",
        "BERTH_NO_CACHE=1",
        "BERTH_BYPASS=1",
        "refuses",
    ] {
        assert!(note.contains(needle), "{needle} missing in {note}");
    }
    assert!(!note.contains("timeout"), "{note}");
    let words = note.split_whitespace().count();
    assert!(words <= 220, "{words} words: {note}");
}

#[test]
fn prefix_is_the_path_when_berth_is_not_on_path() {
    let path = "/opt/my tools/berth";
    let quoted = "'/opt/my tools/berth'";
    assert_eq!(
        decide_with(quoted, path, APP, "cargo test"),
        Decision::Rewrite {
            command: "'/opt/my tools/berth' cargo test".into(),
            exclusive: false,
            no_cache: false,
            time: false,
        }
    );
    assert_eq!(
        decide_with(quoted, path, APP, "'/opt/my tools/berth' cargo test"),
        Decision::Pass
    );
    assert_eq!(
        decide_with(quoted, path, APP, "berth cargo test"),
        Decision::Pass
    );
    let Decision::Refuse { reason } = decide_with(quoted, path, APP, "echo $(cargo test)") else {
        panic!()
    };
    assert!(
        reason.contains("echo $('/opt/my tools/berth' cargo test)"),
        "{reason}"
    );
    assert_eq!(
        decide_with(
            SELF,
            SELF,
            MARA,
            "/opt/berth/bin/berth cargo test --release"
        ),
        Decision::Rewrite {
            command: "/opt/berth/bin/berth --exclusive cargo test --release".into(),
            exclusive: true,
            no_cache: false,
            time: false,
        }
    );
    assert_eq!(
        decide_with(quoted, path, MARA, "uninstall"),
        Decision::Rewrite {
            command: "'/opt/my tools/berth' --no-cache -- uninstall".into(),
            exclusive: false,
            no_cache: true,
            time: false,
        }
    );
}

#[test]
fn context_is_long_once_then_one_line() {
    let rewrite = decide(APP, "cargo test");
    let long = context(&rewrite, true);
    let short = context(&rewrite, false);
    for needle in [
        "timeout",
        "75",
        "machine busy, retry later",
        "BERTH_BYPASS=1",
        "--exclusive",
        "berth --no-cache <command>",
        "BERTH_NO_CACHE=1",
    ] {
        assert!(long.contains(needle), "{needle} missing in {long}");
    }
    assert!(!short.contains('\n') && short.len() < 160, "{short}");
    let exclusive = decide(MARA, "cargo test --release");
    assert!(context(&exclusive, false).contains("`--exclusive` added"));
    let no_cache = decide(MARA, "cargo build");
    assert!(context(&no_cache, false).contains("`--no-cache` added"));
    let both = decide(MARA, "cargo build --release");
    assert!(context(&both, false).contains("`--exclusive --no-cache` added"));
    let timed = decide(APP, "time cargo test");
    assert!(context(&timed, false).contains("`time`"));
    let refused = decide(APP, "echo $(cargo test)");
    assert!(context(&refused, true).contains("refused"));
    for decision in [rewrite, exclusive, no_cache, both, refused] {
        let long = context(&decision, true);
        let words = long.split_whitespace().count();
        assert!(words <= 135, "{words} words: {long}");
        let short = context(&decision, false);
        assert!(!short.contains('\n') && short.len() < 180, "{short}");
    }
}

/// The hook writes `berth -- <program>` for the programs that `berth <program>` would take for
/// one of its own subcommands, so its list must be the one `main` dispatches on.
#[test]
fn subcommands_are_those_of_main() {
    let mut usage: Vec<&str> = crate::USAGE
        .lines()
        .take_while(|line| *line != "Examples")
        .filter_map(|line| {
            line.trim()
                .trim_start_matches("usage:")
                .trim()
                .strip_prefix("berth ")
        })
        .filter_map(|rest| rest.split_whitespace().next())
        .filter(|word| word.starts_with(|c: char| c.is_ascii_lowercase()))
        .flat_map(|word| word.split('|'))
        .collect();
    usage.sort_unstable();
    let mut ours = super::rules::SUBCOMMANDS.to_vec();
    ours.sort_unstable();
    assert_eq!(usage, ours);
}

#[test]
fn example_configuration() {
    let _: Config = toml::from_str(include_str!("../../examples/config.toml")).unwrap();
    let decide = |project: &str, command: &str| {
        let config = match project {
            "mara" => include_str!("../../examples/mara.toml"),
            "nx-rust" => include_str!("../../examples/nx-rust.toml"),
            "zban" => include_str!("../../examples/zban.toml"),
            _ => "",
        };
        let _: crate::config::CheckoutRules = toml::from_str(config).unwrap();
        let cfg: Config = toml::from_str(config).unwrap();
        let patterns = Patterns::new(&cfg);
        let cx = Context {
            patterns: &patterns,
            cwd: PathBuf::from("/src").join(project),
            home: None,
            project_of: &project_of,
            trace: None,
            prefix: "berth".to_owned().into(),
            self_path: None,
        };
        match analyze(&cx, command) {
            Decision::Rewrite { command, .. } => command,
            Decision::Pass => String::new(),
            other => panic!("{other:?}"),
        }
    };
    let exclusive = |project: &str, command: &str| {
        let got = decide(project, command);
        assert!(
            got.contains("berth --exclusive "),
            "{project}: {command} -> {got:?}"
        );
    };
    let shared = |project: &str, command: &str| {
        let got = decide(project, command);
        assert_eq!(got, format!("berth {command}"), "{project}: {command}");
    };
    exclusive(
        "mara",
        "cargo test --package mara --test performance --release --locked",
    );
    exclusive("mara", "cargo test --release --workspace");
    exclusive("mara", "cargo test -r -p mara");
    exclusive("mara", "cargo test --profile release");
    exclusive("mara", "cargo nextest run --cargo-profile release");
    shared("mara", "cargo test --workspace --locked");
    shared(
        "mara",
        "cargo test --package mara --test performance --locked",
    );
    shared("mara", "cargo build --release");
    shared("mara", "scripts/verify.sh full");
    assert_eq!(decide("mara", "scripts/verify.sh check /tmp/e"), "");
    exclusive("nx-rust", "pnpm nx bench benched");
    exclusive("nx-rust", "nx run benched:bench");
    exclusive("nx-rust", "pnpm nx run-many -t build,bench");
    exclusive("nx-rust", "nx affected --targets=bench");
    exclusive("nx-rust", "cargo bench -p benched");
    exclusive("nx-rust", "time cargo affected status");
    exclusive("nx-rust", "time berth cargo affected status");
    exclusive("nx-rust", "hyperfine 'cargo affected status'");
    shared("nx-rust", "pnpm nx run-many -t build lint test");
    shared("nx-rust", "pnpm nx e2e nx-rust-e2e");
    shared("nx-rust", "pnpm nx test benched");
    assert_eq!(decide("nx-rust", "pnpm nx format:check --all"), "");
    assert_eq!(decide("nx-rust", "pnpm nx local-registry"), "");
    for project in ["mara", "nx-rust", "zban"] {
        exclusive(project, "pnpm nx bench core");
        exclusive(project, "pnpm nx run core:bench");
        exclusive(project, "pnpm nx affected -t=test,bench");
    }
    for command in [
        "pnpm run checks",
        "pnpm nx run mara:test:performance",
        "nx run mara:test -c performance",
        "pnpm nx run mara:test --configuration=performance",
        "nx test mara --configuration performance",
        "pnpm nx test mara -c=performance",
        "nx test mara -c performance",
    ] {
        exclusive("mara", command);
    }
    shared("mara", "pnpm checks:fast");
    shared("zban", "cargo check --workspace");
    shared("zban", "pnpm nx run-many -t test");
    assert_eq!(decide("scratch", "cargo test --release"), "");
}

/// Each `((` is told from arithmetic once. If every level were read twice, this would not end.
#[test]
fn nested_parentheses_do_not_multiply_the_work() {
    let inner = "echo; ".repeat(1000);
    let deep = format!(
        "{}{inner}cargo test{}",
        "$((echo; ".repeat(20),
        ") )".repeat(20)
    );
    assert!(super::shell::parse(&deep).is_ok(), "nested too deep");
    assert!(matches!(decide(APP, &deep), Decision::Refuse { .. }));
}

/// Too deep is a parse error, never a stack overflow, which would abort the hook.
#[test]
fn deep_nesting_does_not_exhaust_the_stack() {
    for (open, close) in [
        ("$[", "]"),
        ("${a:-", "}"),
        ("\"${a:-", "}\""),
        ("$((", "))"),
        ("$(echo ", ")"),
        ("(", ")"),
        ("<(echo ", ")"),
    ] {
        let deep = format!("{}1{}", open.repeat(5_000), close.repeat(5_000));
        for line in [
            format!("echo {deep}; cargo test"),
            format!("cat <<EOF\n{deep}\nEOF\ncargo test"),
            format!("x=({deep}); cargo test"),
        ] {
            let decision = decide(APP, &line);
            assert!(!matches!(decision, Decision::Pass), "{open:?} passed");
        }
    }
}

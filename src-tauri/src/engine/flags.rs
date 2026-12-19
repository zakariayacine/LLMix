//! Discover which command-line flags the installed llama-server accepts
//! (parsed from `--help`), so profiles can be checked before launch.

use std::collections::BTreeSet;

/// Flag names found in `llama-server --help` output.
///
/// Help lines look like:
/// `-t,    --threads N                      number of CPU threads...`
/// `-cmoe, --cpu-moe                        keep all MoE weights in CPU`
/// `--mmap, --no-mmap                       ...`
/// Flags are read at the start of the line, until the description begins
/// (first token starting with a lowercase letter or a parenthesis).
pub fn parse_help(help: &str) -> BTreeSet<String> {
    let mut flags = BTreeSet::new();
    for line in help.lines() {
        let line = line.trim_start();
        if !line.starts_with('-') {
            continue;
        }
        for tok in line.split(|c: char| c.is_whitespace() || c == ',') {
            if tok.is_empty() {
                continue;
            }
            if is_flag(tok) {
                flags.insert(tok.to_string());
            } else if tok.starts_with(|c: char| c.is_ascii_lowercase() || c == '(') {
                break; // description reached
            }
            // otherwise: placeholder (N, TYPE, [on|off], {a,b}, <x>...) → keep scanning
        }
    }
    flags
}

fn is_flag(tok: &str) -> bool {
    let body = tok.trim_start_matches('-');
    let dashes = tok.len() - body.len();
    (dashes == 1 || dashes == 2)
        && body.starts_with(|c: char| c.is_ascii_alphabetic())
        && body.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

/// Split a free-form argument string like the shell would (double quotes group words).
pub fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut has_token = false;
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                has_token = true;
            }
            c if c.is_whitespace() && !quoted => {
                if has_token {
                    out.push(std::mem::take(&mut cur));
                    has_token = false;
                }
            }
            c => {
                cur.push(c);
                has_token = true;
            }
        }
    }
    if has_token {
        out.push(cur);
    }
    out
}

/// Flags in `args` unknown to this llama-server build.
/// Values (`-1`, `0.9`, `q8_0`, …) and `--flag=value` forms are handled.
pub fn unknown_flags(args: &[String], known: &BTreeSet<String>) -> Vec<String> {
    args.iter()
        .filter_map(|a| {
            let name = a.split_once('=').map_or(a.as_str(), |(n, _)| n);
            (is_flag(name) && !known.contains(name)).then(|| name.to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HELP: &str = r#"
----- common params -----

-h,    --help, --usage                  print usage and exit
-t,    --threads N                      number of CPU threads to use during generation (default: -1)
                                        (env: LLAMA_ARG_THREADS)
-c,    --ctx-size N                     size of the prompt context (default: 4096, 0 = loaded from model)
-ub,   --ubatch-size N                  physical maximum batch size (default: 512)
-ctk,  --cache-type-k TYPE              KV cache data type for K
                                        allowed values: f32, f16, bf16, q8_0, q4_0
--mmap, --no-mmap                       whether to memory-map model (default: enabled)
-cmoe, --cpu-moe                        keep all Mixture of Experts (MoE) weights in the CPU
-ngl,  --gpu-layers, --n-gpu-layers N   max. number of layers to store in VRAM
-fit,  --fit [on|off]                   whether to adjust unset arguments to fit in device memory
-sm,   --split-mode {none,layer,row}    how to split the model across multiple GPUs
"#;

    #[test]
    fn parses_short_and_long_flags() {
        let f = parse_help(HELP);
        for flag in [
            "-h", "--help", "--usage", "-t", "--threads", "-c", "--ctx-size", "-ub", "-ctk",
            "--cache-type-k", "--mmap", "--no-mmap", "-cmoe", "--cpu-moe", "-ngl", "--gpu-layers",
            "--n-gpu-layers", "-fit", "--fit", "-sm", "--split-mode",
        ] {
            assert!(f.contains(flag), "missing {flag}");
        }
    }

    #[test]
    fn ignores_values_and_descriptions() {
        let f = parse_help(HELP);
        assert!(!f.contains("-1"));
        assert!(!f.contains("--N"));
        assert!(f.iter().all(|x| x.starts_with('-')));
        assert!(!f.contains("-to")); // no words from descriptions
    }

    #[test]
    fn detects_unknown_flags_in_reference_command() {
        let known = parse_help(HELP);
        let args = split_args(
            "-m model.gguf --cpu-moe --moe-cache-mib 1000 -c 16384 -ub 256 -fit off -ctk q8_0 -t 8 --threads=8",
        );
        assert_eq!(unknown_flags(&args, &known), ["-m", "--moe-cache-mib"]);
    }

    #[test]
    fn negative_numbers_are_values() {
        let known = parse_help(HELP);
        assert!(unknown_flags(&split_args("-t -1"), &known).is_empty());
    }

    #[test]
    fn split_args_handles_quotes() {
        assert_eq!(
            split_args(r#"-m "D:\Models\My Model.gguf" -c  4096 --x """#),
            ["-m", r"D:\Models\My Model.gguf", "-c", "4096", "--x", ""]
        );
    }
}

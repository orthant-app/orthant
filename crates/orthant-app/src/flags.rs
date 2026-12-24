//! Developer launch switches and their identity log spelling.

use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Flags {
    pub per_summon_panels: bool,
    pub no_overrides: bool,
    pub seed_delay_ms: Option<u64>,
    pub seed_rect_offset: f64,
    pub state_dir: Option<PathBuf>,
    pub migrate_from: Option<PathBuf>,
    pub dev_page: bool,
}

impl Flags {
    pub fn resident_panels(&self) -> bool {
        !self.per_summon_panels
    }

    /// Parses arguments after the program name, rejecting unknown and repeated flags.
    pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Flags, String> {
        let mut flags = Flags::default();
        let mut seen: Vec<String> = Vec::new();
        for arg in args {
            let name = arg.split('=').next().unwrap_or("").to_string();
            if seen.contains(&name) {
                return Err(format!("flag given twice: {name}"));
            }
            match name.as_str() {
                "--per-summon-panels" => flags.per_summon_panels = switch(&arg)?,
                "--no-overrides" => flags.no_overrides = switch(&arg)?,
                "--dev-page" => flags.dev_page = switch(&arg)?,
                "--seed-delay-ms" => {
                    flags.seed_delay_ms = Some(
                        arg.split_once('=')
                            .and_then(|(_, v)| v.parse().ok())
                            .ok_or_else(|| format!("{arg}: expected whole milliseconds"))?,
                    );
                }
                "--seed-rect-offset" => flags.seed_rect_offset = number(&arg)?,
                "--state-dir" => flags.state_dir = Some(path(&arg)?),
                "--migrate-from" => flags.migrate_from = Some(path(&arg)?),
                _ => return Err(format!("unknown flag: {arg}")),
            }
            seen.push(name);
        }
        Ok(flags)
    }

    /// The `flags=` value of the identity line: the flags given, in a
    /// fixed order, comma-separated, or `none`. `--per-summon-panels` comes
    /// first, before the seed delay.
    pub fn describe(&self) -> String {
        let mut out: Vec<String> = Vec::new();
        if self.per_summon_panels {
            out.push("--per-summon-panels".into());
        }
        if self.no_overrides {
            out.push("--no-overrides".into());
        }
        if let Some(ms) = self.seed_delay_ms {
            out.push(format!("--seed-delay-ms={ms}"));
        }
        let n = self.seed_rect_offset;
        if n != 0.0 {
            out.push(format!("--seed-rect-offset={n}"));
        }
        if let Some(path) = &self.state_dir {
            out.push(format!("--state-dir={}", path.display()));
        }
        if let Some(path) = &self.migrate_from {
            out.push(format!("--migrate-from={}", path.display()));
        }
        if self.dev_page {
            out.push("--dev-page".into());
        }
        if out.is_empty() {
            "none".into()
        } else {
            out.join(",")
        }
    }
}

fn path(arg: &str) -> Result<PathBuf, String> {
    arg.split_once('=')
        .filter(|(_, value)| !value.is_empty())
        .map(|(_, value)| PathBuf::from(value))
        .ok_or_else(|| format!("{arg}: needs a non-empty path"))
}

fn switch(arg: &str) -> Result<bool, String> {
    if arg.contains('=') {
        Err(format!("{arg}: takes no value"))
    } else {
        Ok(true)
    }
}

fn number(arg: &str) -> Result<f64, String> {
    let value = arg
        .split_once('=')
        .map(|(_, v)| v)
        .ok_or_else(|| format!("{arg}: needs =N"))?;
    match value.parse::<f64>() {
        Ok(n) if n.is_finite() => Ok(n),
        _ => Err(format!("{arg}: not a finite number")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn dev_page_is_a_switch_described_last() {
        let flags = Flags::parse(args(&[
            "--dev-page",
            "--migrate-from=file",
            "--no-overrides",
        ]));
        assert!(
            flags.as_ref().is_ok_and(|flags| flags.dev_page),
            "{flags:?}"
        );
        assert_eq!(
            flags.unwrap().describe(),
            "--no-overrides,--migrate-from=file,--dev-page"
        );
        assert!(Flags::parse(args(&["--dev-page", "--dev-page"])).is_err());
        assert!(Flags::parse(args(&["--dev-page=1"])).is_err());
    }

    #[test]
    fn paths_are_required_once_and_follow_seed_flags_in_description() {
        let flags = Flags::parse(args(&[
            "--migrate-from=/tmp/b.plist",
            "--state-dir=/tmp/a",
            "--seed-rect-offset=20",
        ]));
        assert!(flags.is_ok(), "{flags:?}");
        let flags = flags.unwrap();
        assert_eq!(flags.state_dir, Some(PathBuf::from("/tmp/a")));
        assert_eq!(flags.migrate_from, Some(PathBuf::from("/tmp/b.plist")));
        assert_eq!(
            flags.describe(),
            "--seed-rect-offset=20,--state-dir=/tmp/a,--migrate-from=/tmp/b.plist"
        );
        for name in ["--state-dir", "--migrate-from"] {
            assert!(Flags::parse(args(&[name])).is_err());
            assert!(Flags::parse(args(&[&format!("{name}=")])).is_err());
            assert!(Flags::parse(args(&[&format!("{name}=a"), &format!("{name}=b")])).is_err());
        }
    }

    #[test]
    fn parses_every_seed_flag() {
        let flags = Flags::parse(args(&[
            "--no-overrides",
            "--seed-delay-ms=150",
            "--seed-rect-offset=20",
        ]))
        .unwrap();
        assert_eq!(
            flags,
            Flags {
                per_summon_panels: false,
                no_overrides: true,
                seed_delay_ms: Some(150),
                seed_rect_offset: 20.0,
                state_dir: None,
                migrate_from: None,
                dev_page: false,
            }
        );
    }

    #[test]
    fn defaults_are_off() {
        let flags = Flags::parse(args(&[])).unwrap();
        assert_eq!(
            flags,
            Flags {
                per_summon_panels: false,
                no_overrides: false,
                seed_delay_ms: None,
                seed_rect_offset: 0.0,
                state_dir: None,
                migrate_from: None,
                dev_page: false,
            }
        );
    }

    #[test]
    fn rejects_unknown_flag() {
        assert!(Flags::parse(args(&["--nope"])).is_err());
    }

    #[test]
    fn rejects_bad_values() {
        for bad in [
            "--seed-delay-ms",
            "--seed-delay-ms=abc",
            "--seed-delay-ms=-1",
            "--seed-delay-ms=4.1",
            "--seed-rect-offset=NaN",
            "--no-overrides=1",
        ] {
            assert!(Flags::parse(args(&[bad])).is_err(), "{bad} was accepted");
        }
        assert!(Flags::parse(args(&["--no-overrides", "--no-overrides"])).is_err());
    }

    #[test]
    fn describes_flags_for_the_identity_line() {
        assert_eq!(Flags::default().describe(), "none");
        let flags = Flags::parse(args(&["--seed-rect-offset=20", "--no-overrides"])).unwrap();
        assert_eq!(flags.describe(), "--no-overrides,--seed-rect-offset=20");
    }

    /// The comparison flag parses, takes no
    /// value, is refused twice, and is described first, before the seed delay
    /// the paired session adds to it, whatever order it was given in.
    #[test]
    fn the_per_summon_flag_parses_and_is_described_first() {
        let flags = Flags::parse(args(&["--per-summon-panels"])).unwrap();
        assert!(flags.per_summon_panels);
        assert_eq!(
            flags,
            Flags {
                per_summon_panels: true,
                ..Flags::default()
            }
        );
        assert_eq!(flags.describe(), "--per-summon-panels");
        assert!(
            Flags::parse(args(&["--per-summon-panels", "--per-summon-panels"])).is_err(),
            "given twice"
        );
        assert!(
            Flags::parse(args(&["--per-summon-panels=1"])).is_err(),
            "takes no value"
        );
        let paired = Flags::parse(args(&["--per-summon-panels", "--seed-delay-ms=4"])).unwrap();
        assert_eq!(paired.describe(), "--per-summon-panels,--seed-delay-ms=4");
        let reversed = Flags::parse(args(&["--seed-delay-ms=4", "--per-summon-panels"])).unwrap();
        assert_eq!(
            reversed.describe(),
            "--per-summon-panels,--seed-delay-ms=4",
            "the order is describe()'s, not the arguments'"
        );
        let first = Flags::parse(args(&["--no-overrides", "--per-summon-panels"])).unwrap();
        assert_eq!(
            first.describe(),
            "--per-summon-panels,--no-overrides",
            "first of every flag"
        );
        assert!(
            !Flags::parse(args(&[])).unwrap().per_summon_panels,
            "off by default"
        );
    }

    #[test]
    fn resident_panels_are_enabled_by_default_and_per_summon_flag_disables_them() {
        assert!(Flags::parse(args(&[])).unwrap().resident_panels());
        assert!(
            !Flags::parse(args(&["--per-summon-panels"]))
                .unwrap()
                .resident_panels()
        );
        assert!(Flags::parse(args(&["--resident-panels"])).is_err());
    }
}

//! Wall-clock timing of a native build: the phases of the whole run and,
//! per package, the time spent before `build` starts (dependency list and
//! downloads) and inside it. Printed as a summary at the end of the build so
//! slow phases can be found without reading the build logs.
use std::time::{Duration, Instant};

/// How the build root of one package was initialised.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitMode {
    /// `--no-init`: the root was ready for the same inputs.
    Skipped,
    /// The package list came from gbs-rs (`--rpmlist`).
    NativeList,
    /// `init_buildsystem` worked out the package list itself.
    Original,
}

impl InitMode {
    fn label(self) -> &'static str {
        match self {
            InitMode::Skipped => "init skipped",
            InitMode::NativeList => "native list",
            InitMode::Original => "full init",
        }
    }
}

/// What one package build took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageTiming {
    pub name: String,
    /// 0 success, 1 failure, -1 not started.
    pub status: i32,
    pub init: InitMode,
    /// From the start of the package to the start of `build`.
    pub setup: Duration,
    /// The `build` run itself (root initialisation and rpmbuild).
    pub build: Duration,
}

/// Named phases of a run in the order they happened.
#[derive(Debug, Default)]
pub struct Phases {
    done: Vec<(String, Duration)>,
    current: Option<(String, Instant)>,
}

impl Phases {
    /// Ends the running phase, if any, and starts `name`.
    pub fn start(&mut self, name: &str) {
        self.end();
        self.current = Some((name.to_string(), Instant::now()));
    }

    /// Ends the running phase.
    pub fn end(&mut self) {
        if let Some((n, t)) = self.current.take() {
            self.done.push((n, t.elapsed()));
        }
    }

    /// The finished phases.
    #[must_use]
    pub fn list(&self) -> &[(String, Duration)] {
        &self.done
    }
}

/// `1.2s`, `59.0s`, `1m02s`, `1h03m`.
#[must_use]
pub fn fmt_duration(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{:.1}s", d.as_secs_f64())
    } else if s < 3600 {
        format!("{}m{:02}s", s / 60, s % 60)
    } else {
        format!("{}h{:02}m", s / 3600, (s % 3600) / 60)
    }
}

fn status_label(status: i32) -> &'static str {
    match status {
        0 => "ok",
        -1 => "not started",
        _ => "failed",
    }
}

/// The summary lines: the phases, then the packages, slowest first.
#[must_use]
pub fn summary(
    phases: &[(String, Duration)],
    packages: &[PackageTiming],
    total: Duration,
) -> Vec<String> {
    let mut out = vec![format!("timing: total {}", fmt_duration(total))];
    for (name, d) in phases {
        out.push(format!("  {name}: {}", fmt_duration(*d)));
    }
    if packages.is_empty() {
        return out;
    }
    let mut packs: Vec<&PackageTiming> = packages.iter().collect();
    packs.sort_by(|a, b| {
        (b.setup + b.build)
            .cmp(&(a.setup + a.build))
            .then_with(|| a.name.cmp(&b.name))
    });
    let width = packs.iter().map(|p| p.name.len()).max().unwrap_or(0);
    out.push("  packages (slowest first): total = setup + build".into());
    for p in packs {
        out.push(format!(
            "    {:<width$}  {:>7} = {:>7} + {:>7}  {}, {}",
            p.name,
            fmt_duration(p.setup + p.build),
            fmt_duration(p.setup),
            fmt_duration(p.build),
            p.init.label(),
            status_label(p.status),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(name: &str, setup: u64, build: u64, init: InitMode, status: i32) -> PackageTiming {
        PackageTiming {
            name: name.into(),
            status,
            init,
            setup: Duration::from_millis(setup),
            build: Duration::from_millis(build),
        }
    }

    #[test]
    fn durations_switch_units_at_a_minute_and_an_hour() {
        assert_eq!(fmt_duration(Duration::from_millis(1250)), "1.2s");
        assert_eq!(fmt_duration(Duration::from_secs(59)), "59.0s");
        assert_eq!(fmt_duration(Duration::from_secs(62)), "1m02s");
        assert_eq!(fmt_duration(Duration::from_secs(3780)), "1h03m");
    }

    #[test]
    fn packages_are_listed_slowest_first_with_their_init_mode_and_status() {
        let lines = summary(
            &[("prepare sources".into(), Duration::from_secs(3))],
            &[
                t("fast", 500, 1000, InitMode::Skipped, 0),
                t("slow", 9000, 40000, InitMode::NativeList, 1),
                t("never", 0, 0, InitMode::Original, -1),
            ],
            Duration::from_secs(60),
        );
        assert_eq!(lines[0], "timing: total 1m00s");
        assert_eq!(lines[1], "  prepare sources: 3.0s");
        assert!(
            lines[3].contains("slow") && lines[3].contains("49.0s"),
            "{lines:?}"
        );
        assert!(lines[3].ends_with("native list, failed"), "{lines:?}");
        assert!(lines[4].contains("fast") && lines[4].ends_with("init skipped, ok"));
        assert!(lines[5].ends_with("full init, not started"));
    }

    #[test]
    fn phases_are_closed_when_the_next_one_starts() {
        let mut p = Phases::default();
        p.start("a");
        p.start("b");
        p.end();
        p.end();
        let names: Vec<&str> = p.list().iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["a", "b"]);
    }
}

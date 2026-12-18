//! Port of depanneur's package scheduling: the direct dependency graph,
//! the topological order, circle detection and the main loop that decides
//! which packages can be built next.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

/// Direct dependencies of the packages that are still to be built
/// (`%pkgddeps`) and the reverse edges (`%pkgrddeps`).
#[derive(Debug, Clone, Default)]
pub struct Graph {
    pub ddeps: BTreeMap<String, Vec<String>>,
    pub rddeps: BTreeMap<String, Vec<String>>,
}

/// A dependency circle, first package repeated at the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Circle(pub Vec<String>);

impl Graph {
    /// `update_pkgddeps`: `raw` holds, per package, the source packages its
    /// build dependencies come from, in discovery order.
    #[must_use]
    pub fn new(
        raw: &BTreeMap<String, Vec<String>>,
        skipped: &HashSet<String>,
        done: &[String],
    ) -> Self {
        let mut ddeps: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (name, deps) in raw {
            if skipped.contains(name) || done.contains(name) {
                continue;
            }
            let mut out: Vec<String> = Vec::new();
            for so in deps {
                if so != name && !skipped.contains(so) && !done.contains(so) && !out.contains(so) {
                    out.push(so.clone());
                }
            }
            ddeps.insert(name.clone(), out);
        }
        let mut rddeps: BTreeMap<String, Vec<String>> =
            ddeps.keys().map(|k| (k.clone(), Vec::new())).collect();
        for (pack, deps) in &ddeps {
            for d in deps {
                rddeps.entry(d.clone()).or_default().push(pack.clone());
            }
        }
        Self { ddeps, rddeps }
    }

    /// `get_top_order`: breadth first topological order, packages without
    /// dependencies first, ties in name order.
    ///
    /// # Errors
    /// Returns the circle that keeps packages from being ordered.
    pub fn top_order(&self) -> Result<Vec<String>, Circle> {
        let mut queue: std::collections::VecDeque<&String> = self
            .ddeps
            .iter()
            .filter(|(_, d)| d.is_empty())
            .map(|(k, _)| k)
            .collect();
        let mut complete: HashMap<&String, usize> = self.ddeps.keys().map(|k| (k, 0)).collect();
        let mut order: Vec<String> = Vec::new();
        while let Some(cur) = queue.pop_front() {
            order.push(cur.clone());
            for r in self.rddeps.get(cur).into_iter().flatten() {
                let c = complete.entry(r).or_insert(0);
                *c += 1;
                if self.ddeps.get(r).map_or(0, Vec::len) == *c {
                    queue.push_back(r);
                }
            }
        }
        let placed: HashSet<&String> = order.iter().collect();
        let left: Vec<&String> = self.ddeps.keys().filter(|k| !placed.contains(k)).collect();
        match self.find_any_circle(&left) {
            Some(c) => Err(c),
            None => Ok(order),
        }
    }

    fn find_any_circle(&self, left: &[&String]) -> Option<Circle> {
        for start in left {
            let mut visit: HashSet<&String> = HashSet::new();
            visit.insert(start);
            let mut stack = vec![(*start).clone()];
            if let Some(c) = self.find_circle(&mut stack, &mut visit) {
                return Some(c);
            }
        }
        None
    }

    fn find_circle<'a>(
        &'a self,
        stack: &mut Vec<String>,
        visit: &mut HashSet<&'a String>,
    ) -> Option<Circle> {
        let cur = stack.last()?.clone();
        for dep in self.ddeps.get(&cur).into_iter().flatten() {
            if visit.contains(dep) && !stack.contains(dep) {
                continue;
            }
            visit.insert(dep);
            if let Some(pos) = stack.iter().position(|s| s == dep) {
                let mut circle: Vec<String> = stack[pos..].to_vec();
                circle.push(dep.clone());
                return Some(Circle(circle));
            }
            stack.push(dep.clone());
            if let Some(c) = self.find_circle(stack, visit) {
                return Some(c);
            }
            stack.pop();
        }
        None
    }
}

/// Puts packages that hold up the longest chain of other builds first:
/// by the length of that chain, then by how many packages wait on them, then
/// in `order`. `order` must be a `top_order` result. The scheduler starts
/// ready packages in this order, so with fewer workers than ready packages the
/// critical path starts first instead of whatever sorts first by name.
#[must_use]
pub fn by_critical_path(order: &[String], g: &Graph) -> Vec<String> {
    let mut height: HashMap<&str, usize> = HashMap::new();
    let mut waiting: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    for p in order.iter().rev() {
        let mut h = 1;
        let mut w: BTreeSet<&str> = BTreeSet::new();
        for r in g.rddeps.get(p).into_iter().flatten() {
            h = h.max(1 + height.get(r.as_str()).copied().unwrap_or(0));
            w.insert(r.as_str());
            if let Some(more) = waiting.get(r.as_str()) {
                w.extend(more.iter().copied());
            }
        }
        height.insert(p.as_str(), h);
        waiting.insert(p.as_str(), w);
    }
    let mut out: Vec<(usize, &String)> = order.iter().enumerate().collect();
    out.sort_by_key(|(i, p)| {
        let p = p.as_str();
        (
            std::cmp::Reverse(height.get(p).copied().unwrap_or(0)),
            std::cmp::Reverse(waiting.get(p).map_or(0, BTreeSet::len)),
            *i,
        )
    });
    out.into_iter().map(|(_, p)| p.clone()).collect()
}

/// What the main loop wants the executor to do next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Poll {
    /// Start these packages now.
    Start(Vec<String>),
    /// Nothing can start; wait for a running package.
    Wait,
    /// Everything is processed or the build was cancelled.
    Finished,
}

/// The state shared by the main loop and the workers.
#[derive(Debug, Clone)]
pub struct Scheduler {
    pub build_order: Vec<String>,
    pub graph: Graph,
    pub total: usize,
    pub done: Vec<String>,
    pub skipped: HashSet<String>,
    pub running: Vec<String>,
    /// Packages whose build dependencies cannot be resolved right now.
    pub tmp_expansion_errors: BTreeSet<String>,
    pub expansion_errors: BTreeSet<String>,
    pub dirty: bool,
    pub term: bool,
    /// Stop after the first failed package (`--fail-fast` or `--keepgoing off`).
    pub stop_on_failure: bool,
    pub max_threads: usize,
}

impl Scheduler {
    #[must_use]
    pub fn new(
        build_order: Vec<String>,
        graph: Graph,
        total: usize,
        skipped: HashSet<String>,
        max_threads: usize,
    ) -> Self {
        Self {
            build_order,
            graph,
            total,
            done: Vec::new(),
            skipped,
            running: Vec::new(),
            tmp_expansion_errors: BTreeSet::new(),
            expansion_errors: BTreeSet::new(),
            dirty: false,
            term: false,
            stop_on_failure: false,
            max_threads: max_threads.max(1),
        }
    }

    /// One pass of depanneur's main loop. `refresh` re-reads the local
    /// repository and returns the packages that still cannot be expanded; it
    /// runs only after a package was built.
    pub fn poll(&mut self, refresh: &mut dyn FnMut() -> BTreeSet<String>) -> Poll {
        if self.term {
            return Poll::Finished;
        }
        let idles = self.max_threads.saturating_sub(self.running.len());
        if self.dirty {
            self.tmp_expansion_errors = refresh();
            self.dirty = false;
        }
        let mut order: Vec<String> = Vec::new();
        let mut clean: Vec<String> = Vec::new();
        for name in &self.build_order {
            if !self.done.contains(name)
                && !self.skipped.contains(name)
                && !self.running.contains(name)
            {
                if self.tmp_expansion_errors.contains(name) {
                    continue;
                }
                let ready = self.graph.ddeps.get(name).into_iter().flatten().all(|d| {
                    self.skipped.contains(d)
                        || self.expansion_errors.contains(d)
                        || self.done.contains(d)
                });
                if ready {
                    order.push(name.clone());
                    if idles <= order.len() {
                        break;
                    }
                }
            } else {
                clean.push(name.clone());
            }
        }
        self.build_order.retain(|n| !clean.contains(n));
        if order.is_empty() && self.running.is_empty() && !self.dirty {
            self.expansion_errors = self.tmp_expansion_errors.clone();
            if self.total == self.done.len() + self.skipped.len() + self.expansion_errors.len() {
                self.term = true;
            }
        }
        if self.term {
            return Poll::Finished;
        }
        if order.is_empty() {
            return Poll::Wait;
        }
        order.truncate(idles);
        for n in &order {
            self.running.push(n.clone());
        }
        if order.is_empty() {
            Poll::Wait
        } else {
            Poll::Start(order)
        }
    }

    /// `worker_thread`'s bookkeeping once a package is processed.
    pub fn finish(&mut self, name: &str, status: i32) {
        self.running.retain(|n| n != name);
        self.done.push(name.to_string());
        if status == 0 {
            self.dirty = true;
        }
        if self.stop_on_failure && status == 1 {
            self.term = true;
        }
    }
}

/// The result of running a whole build.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Packages in the order they were started.
    pub started: Vec<String>,
    /// Exit status per package.
    pub status: BTreeMap<String, i32>,
}

/// Builds one package on a worker; returns the exit status.
pub type Runner = dyn Fn(&str, usize) -> i32 + Send + Sync;

/// Drives `sched` with up to `max_threads` concurrent builds.
///
/// `cancel` is the user's interrupt (`$TERM`); set it from a signal handler.
pub fn execute(
    sched: &mut Scheduler,
    runner: Arc<Runner>,
    refresh: &mut dyn FnMut() -> BTreeSet<String>,
    cancel: &AtomicBool,
) -> Outcome {
    let mut out = Outcome::default();
    let mut idle: Vec<usize> = (0..sched.max_threads).collect();
    let (tx, rx) = mpsc::channel::<(String, usize, i32)>();
    let mut handles = Vec::new();
    loop {
        if cancel.load(Ordering::SeqCst) {
            sched.term = true;
        }
        match sched.poll(refresh) {
            Poll::Finished => break,
            Poll::Start(names) => {
                for name in names {
                    idle.sort_unstable();
                    let worker = idle.remove(0);
                    out.started.push(name.clone());
                    let (tx, runner) = (tx.clone(), Arc::clone(&runner));
                    handles.push(std::thread::spawn(move || {
                        let st = runner(&name, worker);
                        let _ = tx.send((name, worker, st));
                    }));
                }
                continue;
            }
            Poll::Wait => {}
        }
        if let Ok((name, worker, st)) = rx.recv_timeout(Duration::from_millis(100)) {
            idle.push(worker);
            out.status.insert(name.clone(), st);
            sched.finish(&name, st);
        }
    }
    // let running builds end, like depanneur does before it reports
    while !sched.running.is_empty() {
        if let Ok((name, worker, st)) = rx.recv() {
            idle.push(worker);
            out.status.insert(name.clone(), st);
            sched.finish(&name, st);
        } else {
            break;
        }
    }
    for h in handles {
        let _ = h.join();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Mutex;

    fn graph(edges: &[(&str, &[&str])]) -> Graph {
        let raw: BTreeMap<String, Vec<String>> = edges
            .iter()
            .map(|(k, v)| {
                (
                    (*k).to_string(),
                    v.iter().map(|s| (*s).to_string()).collect(),
                )
            })
            .collect();
        Graph::new(&raw, &HashSet::new(), &[])
    }

    #[test]
    fn parallel_builds_respect_dependencies_and_worker_limit() {
        // d needs b and c, which need a; e is independent
        let g = graph(&[
            ("a", &[]),
            ("b", &["a"]),
            ("c", &["a"]),
            ("d", &["b", "c"]),
            ("e", &[]),
        ]);
        let order = g.top_order().expect("order");
        let mut s = Scheduler::new(order, g, 5, HashSet::new(), 3);
        let finished = Arc::new(Mutex::new(Vec::<String>::new()));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let workers = Arc::new(Mutex::new(HashSet::<usize>::new()));
        let (f, a, p, w) = (
            Arc::clone(&finished),
            Arc::clone(&active),
            Arc::clone(&peak),
            Arc::clone(&workers),
        );
        let deps: BTreeMap<&str, Vec<&str>> =
            BTreeMap::from([("b", vec!["a"]), ("c", vec!["a"]), ("d", vec!["b", "c"])]);
        let out = execute(
            &mut s,
            Arc::new(move |name: &str, worker: usize| {
                let n = a.fetch_add(1, Ordering::SeqCst) + 1;
                p.fetch_max(n, Ordering::SeqCst);
                assert!(
                    w.lock().expect("lock").insert(worker),
                    "worker {worker} used twice"
                );
                for d in deps.get(name).into_iter().flatten() {
                    assert!(
                        f.lock().expect("lock").iter().any(|x| x == d),
                        "{name} started before {d} finished"
                    );
                }
                std::thread::sleep(Duration::from_millis(60));
                f.lock().expect("lock").push(name.to_string());
                w.lock().expect("lock").remove(&worker);
                a.fetch_sub(1, Ordering::SeqCst);
                0
            }),
            &mut BTreeSet::new,
            &AtomicBool::new(false),
        );
        assert_eq!(out.started.len(), 5);
        assert!(peak.load(Ordering::SeqCst) >= 2, "nothing ran in parallel");
        assert!(peak.load(Ordering::SeqCst) <= 3, "more builds than workers");
    }

    #[test]
    fn the_longest_chain_starts_first_when_workers_are_short() {
        // a is a leaf; b -> c -> d is a chain that a single worker should start first
        let g = graph(&[("a", &[]), ("b", &[]), ("c", &["b"]), ("d", &["c"])]);
        let order = g.top_order().expect("order");
        assert_eq!(order, ["a", "b", "c", "d"]);
        let prio = by_critical_path(&order, &g);
        assert_eq!(prio, ["b", "c", "a", "d"]);
        let mut s = Scheduler::new(prio, g, 4, HashSet::new(), 1);
        let out = execute(
            &mut s,
            Arc::new(|_: &str, _| 0),
            &mut BTreeSet::new,
            &AtomicBool::new(false),
        );
        assert_eq!(out.started, ["b", "c", "a", "d"]);
    }

    #[test]
    fn more_waiting_packages_break_ties_between_equal_chains() {
        // x and y both head a chain of two; three packages wait on y
        let g = graph(&[
            ("x", &[]),
            ("y", &[]),
            ("x1", &["x"]),
            ("y1", &["y"]),
            ("y2", &["y"]),
            ("y3", &["y"]),
        ]);
        let order = g.top_order().expect("order");
        let prio = by_critical_path(&order, &g);
        assert_eq!(&prio[..2], ["y", "x"]);
        // still a valid order: no package before what it depends on
        for (i, p) in prio.iter().enumerate() {
            for d in &g.ddeps[p] {
                assert!(prio[..i].contains(d), "{p} before {d}");
            }
        }
    }

    #[test]
    fn a_cancelled_build_starts_nothing() {
        let g = graph(&[("a", &[]), ("b", &["a"])]);
        let order = g.top_order().expect("order");
        let mut s = Scheduler::new(order, g, 2, HashSet::new(), 2);
        let out = execute(
            &mut s,
            Arc::new(|_: &str, _| 0),
            &mut BTreeSet::new,
            &AtomicBool::new(true),
        );
        assert!(out.started.is_empty());
    }

    #[test]
    fn packages_that_cannot_be_expanded_are_left_out() {
        let g = graph(&[("a", &[]), ("bad", &[]), ("c", &["bad"])]);
        let order = g.top_order().expect("order");
        let mut s = Scheduler::new(order, g, 3, HashSet::new(), 1);
        s.tmp_expansion_errors = BTreeSet::from(["bad".to_string()]);
        let out = execute(
            &mut s,
            Arc::new(|_: &str, _| 0),
            &mut || BTreeSet::from(["bad".to_string()]),
            &AtomicBool::new(false),
        );
        assert_eq!(out.started, vec!["a".to_string(), "c".to_string()]);
    }
}

#!/usr/bin/env python3
"""Differential test: legacy Python gbs vs gbs-rs, run inside a bubblewrap sandbox.

usage: run.py --legacy DIR --rust BIN --work DIR [--seeds N] [--specs N] [--repos N] [--tizen DIR] [--only a,b]
Every case runs the legacy tool first, wipes the case directory, then runs the
Rust tool in an identical fresh directory, so absolute paths in argv match.
"""

import argparse, glob, hashlib, json, os, random, re, shutil, subprocess, sys

ap = argparse.ArgumentParser()
ap.add_argument("--legacy", required=True)
ap.add_argument("--rust", required=True)
ap.add_argument("--work", required=True)
ap.add_argument("--seeds", type=int, default=100)
ap.add_argument("--specs", type=int, default=200)
ap.add_argument("--repos", type=int, default=8)
ap.add_argument("--tizen", default=os.path.expanduser("~/tizen"))
ap.add_argument("--only", default="")
A = ap.parse_args()
W = os.path.abspath(A.work)
HOME = W + "/home"
SHIM = W + "/shim"
BIN = W + "/bin"
REC = W + "/rec.jsonl"
DL = chr(36)
UT = "vX"
results = {}


def sh(cmd, cwd=None, env=None, timeout=300):
    base = [
        "bwrap",
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--tmpfs",
        "/var/tmp",
        "--unshare-net",
        "--bind",
        W,
        W,
        "--chdir",
        cwd or W,
    ]
    full = {
        "HOME": HOME,
        "TMPDIR": W + "/tmp",
        "PATH": BIN + ":/usr/local/bin:/usr/bin:/bin",
        "GIT_CONFIG_GLOBAL": HOME + "/.gitconfig",
        "GIT_AUTHOR_NAME": "t",
        "GIT_AUTHOR_EMAIL": "t@t",
        "GIT_COMMITTER_NAME": "t",
        "GIT_COMMITTER_EMAIL": "t@t",
        "LANG": "C.UTF-8",
    }
    full.update(env or {})
    for k, v in full.items():
        base += ["--setenv", k, v]
    p = subprocess.run(base + cmd, capture_output=True, text=True, timeout=timeout)
    return p.returncode, p.stdout, p.stderr


def tool(kind):
    return ["python3", A.legacy + "/tools/gbs"] if kind == "legacy" else [A.rust]


def env_for(kind, shim=True):
    e = {}
    if os.environ.get("LLVM_PROFILE_FILE") and kind == "rust":
        e["LLVM_PROFILE_FILE"] = os.environ["LLVM_PROFILE_FILE"]
    if kind == "legacy":
        e["PYTHONPATH"] = (SHIM + ":" if shim else "") + A.legacy
        e["PYTHONDONTWRITEBYTECODE"] = "1"
    e["GBS_DATA_DIR"] = A.legacy + "/data"
    return e


def reset_dirs():
    for d in (HOME, W + "/tmp", W + "/case"):
        shutil.rmtree(d, ignore_errors=True)
        os.makedirs(d)
    open(HOME + "/.gitconfig", "w").write(
        "[user]\n name = t\n email = t@t\n[commit]\n gpgsign = false\n[init]\n defaultBranch = master\n[safe]\n directory = *\n"
    )


def write_bins():
    os.makedirs(BIN, exist_ok=True)
    rec = 'import json,os,sys\nopen(os.environ["REC"],"a").write(json.dumps([os.path.basename(sys.argv[0])]+sys.argv[1:])+"\\n")\n'
    for n in [
        "depanneur",
        "git-buildpackage-rpm",
        "git-import-srpm",
        "git-import-orig-rpm",
        "gbp-pq-rpm",
        "git-rpm-ch",
        "gbp-clone",
        "gbp-pull",
    ]:
        p = BIN + "/" + n
        open(p, "w").write("#!/usr/bin/python3\n" + rec)
        os.chmod(p, 0o755)
    open(BIN + "/linux32", "w").write('#!/bin/sh\nexec "$@"\n')
    os.chmod(BIN + "/linux32", 0o755)
    os.makedirs(SHIM, exist_ok=True)
    names = {
        "buildpackage_rpm": "git-buildpackage-rpm",
        "import_srpm": "git-import-srpm",
        "import_orig_rpm": "git-import-orig-rpm",
        "pq_rpm": "gbp-pq-rpm",
        "rpm_ch": "git-rpm-ch",
        "clone": "gbp-clone",
        "pull": "gbp-pull",
    }
    code = "import json, os, importlib\n"
    for m, n in names.items():
        code += (
            'def _mk(n):\n    def main(argv):\n        open(os.environ["REC"], "a").write(json.dumps([n] + list(argv[1:])) + "\\n")\n        return 0\n    return main\n'
            'importlib.import_module("gbp.scripts.%s").main = _mk("%s")\n' % (m, n)
        )
    open(SHIM + "/sitecustomize.py", "w").write(code)


def mkrepo(path, specname="x.spec", name="x"):
    os.makedirs(path + "/packaging")
    open(path + "/packaging/" + specname, "w").write(
        "Name: %s\nVersion: 1.0\nRelease: 1\nSummary: s\nLicense: MIT\n%%description\nd\n"
        % name
    )
    e = dict(os.environ, HOME=HOME, GIT_CONFIG_GLOBAL=HOME + "/.gitconfig")
    for c in (
        ["git", "init", "-q"],
        ["git", "add", "-A"],
        ["git", "commit", "-q", "-m", "init"],
    ):
        subprocess.run(c, cwd=path, check=True, capture_output=True, env=e)


def read_rec():
    if not os.path.exists(REC):
        return []
    out = [json.loads(l) for l in open(REC) if l.strip()]
    os.remove(REC)
    return out


NORM = [
    (re.compile(r"gbp_[A-Za-z0-9_]{6,}"), "gbp_X"),
    (re.compile(r"\.gbs_export_[A-Za-z0-9_]+"), ".gbs_export_X"),
]


def norm(argv):
    argv = [
        ("--binary-list=" + a[14:].lstrip(",")) if a.startswith("--binary-list=") else a
        for a in argv
    ]
    out = []
    for a in argv:
        for r, s in NORM:
            a = r.sub(s, a)
        out.append(a)
    return out


def snapshot():
    out = {}
    for p in [HOME + "/.gbs.conf", W + "/case/repo/.gbs.conf"]:
        if os.path.exists(p):
            out[p] = open(p).read()
    return out


def run_both(args, setup, cwd_rel="repo"):
    got = {}
    for kind in ("legacy", "rust"):
        reset_dirs()
        setup()
        env = dict(env_for(kind), REC=REC)
        rc, out, err = sh(tool(kind) + args, cwd=W + "/case/" + cwd_rel, env=env)
        got[kind] = (rc, [norm(r) for r in read_rec()], snapshot(), err[-300:])
    return got


def record(name, ok, detail=None):
    r = results.setdefault(name, {"pass": 0, "fail": 0, "diffs": []})
    r["pass" if ok else "fail"] += 1
    if not ok and len(r["diffs"]) < 4:
        r["diffs"].append(detail)


def write_home_conf(extra=""):
    os.makedirs(W + "/localrepo", exist_ok=True)
    open(W + "/in.conf", "w").write("Macros:\n")
    open(HOME + "/.gbs.conf", "w").write(
        "[general]\ntmpdir = %s/tmp\nprofile = profile.t\nbuildroot = %s/br\n[profile.t]\nrepos = repo.l\nbuildconf = %s/in.conf\n[repo.l]\nurl = %s/localrepo\n%s"
        % (W, W, W, W, extra)
    )


BOOL = [
    "--overwrite",
    "--clean",
    "--clean-once",
    "--clean-repos",
    "--debug",
    "--baselibs",
    "--skip-conf-repos",
    "--fail-fast",
    "--keep-packs",
    "--use-higher-deps",
    "--not-export-source",
    "--incremental",
    "--no-configure",
    "--ccache",
    "--skip-srcrpm",
    "--include-all",
    "--fallback-to-native",
    "--no-patch-export",
    "--deps",
    "--rdeps",
    "--disable-debuginfo",
    "--export-only",
    "--with-submodules",
    "--nocumulate",
    "--noinit",
]
VAL = {
    "--exclude": ["a", "a,b"],
    "--keepgoing": ["1", "yes"],
    "--extra-packs": ["vim", "vim,git"],
    "--pkg-ccache": ["c.tar"],
    "--icecream": ["0", "4"],
    "--threads": ["1", "3"],
    "--release": ["7"],
    "--style": ["git", "tar"],
    "--profiling": ["/p"],
    "--preordered-list": ["a, b", "x"],
    "--failures-to-rebuild": ["err1|err2", "e"],
    "--rebuild-count": ["2"],
    "--upstream-branch": ["up"],
    "--upstream-tag": [UT],
    "--squash-patches-until": ["abc:x"],
    "--define": ["dist .t", "foo 1"],
    "--spec": ["x.spec"],
    "--packaging-dir": ["pkg"],
    "--binary-list": ["p1,p2", " p3"],
    "--commit": ["HEAD"],
    "--spec-check": ["warn", "off"],
    "-A": ["x86_64", "armv7l", "i586", "aarch64"],
    "-P": ["profile.t"],
}


def build_case(seed):
    r = random.Random(seed)
    args = ["build", "-A", r.choice(VAL["-A"])]
    for f in BOOL:
        if r.random() < 0.2:
            args.append(f)
    for f, vals in VAL.items():
        if f != "-A" and r.random() < 0.25:
            if f == "--define":
                args += [f, r.choice(vals), f, r.choice(vals)]
            else:
                args += [f, r.choice(vals)]
    if r.random() < 0.3:
        args += ["-B", W + "/mybr"]
    if "--noinit" not in args and r.random() < 0.8:
        args += ["-R", W + "/localrepo"]
    if r.random() < 0.15:
        args += ["--package-list", W + "/case/repo"]
    if r.random() < 0.1:
        args += ["--exclude-from-file", W + "/case/ex.txt"]
    if r.random() < 0.1:
        args += ["--binary-from-file", W + "/case/bin.txt"]
    return args


def build_setup():
    write_home_conf()
    mkrepo(W + "/case/repo")
    open(W + "/case/ex.txt", "w").write("z\n")
    open(W + "/case/bin.txt", "w").write("z\n")


def section_build():
    for seed in range(A.seeds):
        args = build_case(seed)
        g = run_both(args, build_setup)
        L, Rr = g["legacy"], g["rust"]
        record(
            "build argv",
            L[0] == Rr[0] and L[1] == Rr[1],
            {
                "seed": seed,
                "args": args,
                "legacy": L[:2] + (L[3],),
                "rust": Rr[:2] + (Rr[3],),
            },
        )


def section_gbsrun():
    """argv of the `gbs build` invocations that agent-cli gbs-run assembles."""
    import itertools

    slot2 = ["-B", W + "/GBS-ROOT-2"]
    for slot, clean, noinit, gcov, include_all, threads in itertools.product(
        (False, True),
        (False, True),
        (False, True),
        (False, True),
        (False, True),
        (None, 3, 4),
    ):
        if clean and noinit:
            continue  # gbs-run never combines them
        args = [
            "-c",
            W + "/case/overlay.conf",
            "build",
            "-A",
            "x86_64",
            "-P",
            "profile.t",
        ]
        if slot:
            args += slot2
        args += ["-D", W + "/in.conf", "--overwrite"]
        if include_all:
            args.append("--include-all")
        if clean:
            args.append("--clean")
        if noinit:
            args.append("--noinit")
        args.append("--ccache")
        if gcov:
            args += ["--define", "gcov 0", "--define", "not_gcov 1"]
        if threads:
            args.append("--threads=%d" % threads)

        def setup():
            build_setup()
            open(W + "/case/overlay.conf", "w").write(
                "[general]\ntmpdir = %s/tmp\n" % W
            )

        g = run_both(args, setup)
        L, Rr = g["legacy"], g["rust"]
        record(
            "gbs-run build argv",
            L[0] == Rr[0]
            and L[1] == Rr[1]
            and len(L[1]) == 1
            and "--ccache" in L[1][0],
            {"args": args, "legacy": L[:2] + (L[3],), "rust": Rr[:2] + (Rr[3],)},
        )


def section_speccheck():
    specs = sorted(glob.glob(A.tizen + "/**/*.spec", recursive=True))
    random.Random(1).shuffle(specs)
    reset_dirs()
    for spec in specs[: A.specs]:
        for fmt in ("json", "text"):
            outs = {}
            for kind in ("legacy", "rust"):
                rc, out, err = sh(
                    tool(kind) + ["speccheck", "--format=" + fmt, spec],
                    env=env_for(kind),
                )
                outs[kind] = (rc, out)
            record(
                "speccheck " + fmt,
                outs["legacy"] == outs["rust"],
                {
                    "spec": spec,
                    "legacy": outs["legacy"][1][:500],
                    "rust": outs["rust"][1][:500],
                },
            )


def section_conf():
    for n, extra in enumerate(
        [
            "user = u\npasswd = hunter2\n",
            "user = u\npasswd = " + DL + "{passwd}\n",
            "user = u\npasswdx = QlpoOTFBWSZTWYfNdxYAAAIBgAoAHAAgADDNAMNEA24u5IpwoSEPmu4s\n",
            "user = u\npasswd = \n",
        ]
    ):

        def setup(extra=extra, n=n):
            write_home_conf()
            open(HOME + "/.gbs.conf", "a").write(
                "[obs.o]\nurl = https://api.x\n" + extra
            )
            mkrepo(W + "/case/repo")
            open(W + "/case/repo/.gbs.conf", "w").write(
                "[repo.p]\nurl = /r\nuser = a\npasswd = secret%d\n" % n
            )

        g = run_both(["build", "-A", "x86_64", "--noinit", "--spec-check=off"], setup)
        L, Rr = g["legacy"], g["rust"]
        record(
            "conf rewrite",
            L[0] == Rr[0] and L[2] == Rr[2],
            {"case": n, "legacy": L[2], "rust": Rr[2]},
        )


def pick(r, opts):
    out = []
    for o in opts:
        if isinstance(o, tuple):
            if r.random() < 0.3:
                out += [o[0], r.choice(o[1])]
        elif r.random() < 0.3:
            out.append(o)
    return out


def section_gbp():
    cases = {
        "import": lambda r: (
            ["import"]
            + pick(
                r,
                [
                    "--no-pristine-tar",
                    "--allow-same-version",
                    "--native",
                    "--orphan-packaging",
                    "--no-patch-import",
                    "--merge",
                    ("--filter", ["*.o", "x"]),
                    ("--upstream-branch", ["up"]),
                    ("--upstream-tag", [UT]),
                    ("--upstream-vcs-tag", ["t1"]),
                    ("--packaging-dir", ["pk"]),
                    ("--author-name", ["N"]),
                    ("--author-email", ["e@x"]),
                ],
            )
            + [r.choice(["/x/a.src.rpm", "/x/b.spec", "/x/c.tar.gz"])]
        ),
        "devel": lambda r: (
            ["devel"]
            + pick(
                r,
                [
                    "--retain-history",
                    ("--packaging-dir", ["packaging"]),
                    ("--upstream-tag", [UT]),
                ],
            )
            + [r.choice(["export", "switch", "drop", "convert"])]
        ),
        "changelog": lambda r: (
            ["changelog"]
            + pick(
                r,
                [
                    "--all",
                    ("--since", ["abc"]),
                    ("--message", ["m"]),
                    ("--packaging-dir", ["packaging"]),
                ],
            )
        ),
        "clone": lambda r: (
            ["clone"]
            + pick(
                r,
                [
                    "--all",
                    ("--depth", ["1"]),
                    ("--upstream-branch", ["u"]),
                    ("--packaging-branch", ["p"]),
                ],
            )
            + ["git://h/p.git"]
        ),
        "pull": lambda r: (
            ["pull"]
            + pick(
                r,
                ["--all", "--force", ("--depth", ["2"]), ("--upstream-branch", ["u"])],
            )
        ),
        "export": lambda r: (
            ["export"]
            + pick(
                r,
                [
                    "--include-all",
                    "--fallback-to-native",
                    "--source-rpm",
                    "--no-patch-export",
                    "--with-submodules",
                    ("--upstream-branch", ["up"]),
                    ("--upstream-tag", [UT]),
                    ("--squash-patches-until", ["abc:x"]),
                    ("--packaging-dir", ["packaging"]),
                    ("-o", [W + "/o"]),
                ],
            )
        ),
    }
    for name, gen in cases.items():
        for seed in range(max(10, A.seeds // 3)):
            args = gen(random.Random(seed * 7 + len(name)))
            g = run_both(args, lambda: (write_home_conf(), mkrepo(W + "/case/repo")))
            L, Rr = g["legacy"], g["rust"]
            record(
                "gbp argv " + name,
                L[0] == Rr[0] and L[1] == Rr[1],
                {
                    "seed": seed,
                    "args": args,
                    "legacy": L[:2] + (L[3],),
                    "rust": Rr[:2] + (Rr[3],),
                },
            )


def tree_hash(root):
    out = {}
    for d, _, files in os.walk(root):
        for f in files:
            p = os.path.join(d, f)
            out[os.path.relpath(p, root)] = hashlib.sha256(
                open(p, "rb").read()
            ).hexdigest()
    return out


def section_export():
    cands = []
    for d in glob.glob(A.tizen + "/**/.git", recursive=True):
        p = os.path.dirname(d)
        if glob.glob(p + "/packaging/*.spec"):
            size = int(
                subprocess.run(
                    ["du", "-sk", d], capture_output=True, text=True
                ).stdout.split()[0]
            )
            cands.append((size, p))
    cands.sort()
    for size, repo in cands[: A.repos]:
        trees, rcs, errs = {}, {}, {}
        for kind in ("legacy", "rust"):
            reset_dirs()
            write_home_conf()
            dst = W + "/case/repo"
            subprocess.run(
                ["git", "clone", "-q", "--no-hardlinks", "--no-tags", repo, dst],
                capture_output=True,
            )
            rc, out, err = sh(
                tool(kind) + ["export", "-o", W + "/case/out"],
                cwd=dst,
                env=dict(env_for(kind, False), PATH="/usr/local/bin:/usr/bin:/bin"),
            )
            rcs[kind], errs[kind] = rc, err[-300:]
            trees[kind] = (
                tree_hash(W + "/case/out") if os.path.isdir(W + "/case/out") else {}
            )
        L, Rr = trees["legacy"], trees["rust"]
        record(
            "export real repos",
            rcs["legacy"] == rcs["rust"] and L == Rr,
            {
                "repo": repo,
                "rc": rcs,
                "n": [len(L), len(Rr)],
                "only_l": sorted(set(L) - set(Rr))[:5],
                "only_r": sorted(set(Rr) - set(L))[:5],
                "differ": [k for k in L if k in Rr and L[k] != Rr[k]][:5],
                "err": errs,
            },
        )


write_bins()
sections = {
    "build": section_build,
    "gbsrun": section_gbsrun,
    "speccheck": section_speccheck,
    "conf": section_conf,
    "gbp": section_gbp,
    "export": section_export,
}
for n, f in sections.items():
    if not A.only or n in A.only.split(","):
        f()
print(json.dumps(results, indent=2))
sys.exit(1 if any(r["fail"] for r in results.values()) else 0)

Name: edge
Version: 1.0
Release: 1
Summary: edge cases
%define simple value-%{_target_cpu}
%define withargs(a:b) arg-%{-a*}-%{-b:yes}-%1-%2-%*-%#
%define nested %{simple}-%{?nope:fallback}-%{!?nope:negalt}
%global gdef gdefval
%bcond_with foo
%bcond_without bar
Source0: %{name}-%{version}.tar.gz
Source1: extra-%{simple}.tar.bz2
Patch3: p.patch
Url: http://x.example/%{name}
ExclusiveArch: %{ix86} x86_64
ExcludeArch: s390
BuildRequires: pkgconfig(a) >= 1.0, pkgconfig(b)
BuildRequires: onlyarm [armv7l]
BuildRequires: notarm [!armv7l,aarch64]
BuildRequires: both [x86_64,armv7l] =< 3
BuildRequires: withargs-%{withargs -a x -b y p1 p2}
BuildRequires: %{nested}
%if %{with foo}
BuildRequires: with-foo
%else
BuildRequires: without-foo
%endif
%if %{without bar}
BuildRequires: no-bar
%endif
%if 0%{?tizen_version_major} >= 7 || "%{_target_cpu}" == "x86_64"
BuildRequires: expr-or
%if 1 && (2 + 3 * 4 == 14)
BuildRequires: nested-if
%endif
%else
BuildRequires: expr-else
%endif
%if !00 && !%{defined gdef} && !0%{?undefinedmacro}
BuildRequires: bad
%endif
%ifarch x86_64 i586
BuildRequires: ifarch-x86
%endif
%ifnarch armv7l
BuildRequires: ifnarch-arm
%endif
%ifos linux
BuildRequires: ifos-linux
%endif
%ifhostarch x86_64
BuildRequires: ifhost
%endif
BuildConflicts: conflicting
#!BuildIgnore: ignoredpkg
Requires(pre): /bin/sh, shadow
PreReq: prereq-pkg
Requires: runtime-only
%expand:BuildRequires: expanded-%{simple}
%{expand:%%define dyn dyn-%{simple}}
BuildRequires: %{dyn}
BuildRequires: unknown-%{unknownmacro}-%%-literal
%description
desc BuildRequires: no
%package -n sub-one
Version: 2.0
BuildRequires: in-sub
%package devel
Summary: dev
%files
%changelog

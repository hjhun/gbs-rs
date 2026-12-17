#!/usr/bin/perl
# Oracle for the dependency expansion of "gbs depends": runs depanneur's own
# refresh_repo/expand_deps (extracted from /usr/bin/depanneur) with Build.pm.
# usage: expand_oracle.pl CONF ARCH CACHEFILE REVFLAG SPEC... ; prints JSON {spec: [ok, items...]}
use strict;
use warnings;
use lib '/usr/lib/build';
use Build;
use Build::Rpm;
use JSON;
use File::Basename;

{
  no warnings 'redefine';
  *Build::get_hostarch = sub { my $h = `uname -m`; chomp $h; $h };
}
my ($conf, $arch, $cachefile, $revflag, @specs) = @ARGV;
my %archpolicies = (
  "x86_64"  => ["x86_64", "i686", "i586", "i486", "i386", "noarch"],
  "i586"    => ["i686", "i586", "i486", "i386", "noarch"],
  "aarch64" => ["aarch64", "noarch"],
  "armv7l"  => ["armv7l", "armv7el", "armv6l", "armv5tejl", "armv5tel", "armv5l", "armv4tl", "armv4l", "armv3l", "noarch"],
);
my @archs = @{$archpolicies{$arch}};

my $src = do { local (@ARGV, $/) = ('/usr/bin/depanneur'); <> };
my ($refresh) = $src =~ /^(sub refresh_repo \{.*?^\})/ms or die "refresh_repo not found";
my ($expand) = $src =~ /^(sub expand_deps \{.*?^\})/ms or die "expand_deps not found";

our ($config, %repo, $order_dir, $use_higher_deps, $vmtype, $reverse_off, $reverse_on);
$config = Build::read_config($arch, $conf);
push @{$config->{'macros'}}, "%define opensuse_bs 0";
$order_dir = dirname($cachefile);
$use_higher_deps = 0;
$vmtype = "";
$reverse_off = 0;
$reverse_on = 1;
my $code = "no strict; no warnings; our (\$config, %repo, \$order_dir, \$use_higher_deps, \$vmtype, \$reverse_off, \$reverse_on, \@archs); $refresh\n$expand\n1;";
@main::archs = @archs;
eval $code or die "eval: $@";
open(my $fh, '<', $cachefile) or die;
# refresh_repo reads "$order_dir/.repo.cache"
main::refresh_repo();
my %out;
for my $s (@specs) {
  my @r = main::expand_deps($s, $revflag);
  $out{$s} = [ map { defined $_ ? $_ : undef } @r ];
}
print JSON->new->canonical->encode(\%out), "\n";

#!/usr/bin/perl
# Oracle for Build::read_config_dist. usage: dist_oracle.pl CONFIGDIR ARCHPATH DIST...
use strict;
use warnings;
use lib '/usr/lib/build';
use Build;
use JSON;
{
  no warnings 'redefine';
  *Build::get_hostarch = sub { my $h = `uname -m`; chomp $h; $h };
}
$SIG{__WARN__} = sub { };
my ($dir, $archpath, @dists) = @ARGV;
my %out;
for my $d (@dists) {
  my $cf = eval { Build::read_config_dist($d, $archpath, $dir) };
  $out{$d} = $cf ? $cf : { error => $@ };
}
print JSON->new->canonical->encode(\%out), "\n";

#!/usr/bin/perl
# Oracle for the Rust port of Build::read_config / read_config_dist.
# usage: buildconf_oracle.pl ARCH CONF... ; prints {path: config} as JSON.
use strict;
use warnings;
use lib '/usr/lib/build';
use Build;
use JSON;

# uname -m keeps its newline in Build.pm; the macro text is equivalent either way.
{
  no warnings 'redefine';
  *Build::get_hostarch = sub { my $h = `uname -m`; chomp $h; $h };
}
my ($arch, @confs) = @ARGV;
my %out;
for my $c (@confs) {
  my $cf = Build::read_config($arch, $c);
  $out{$c} = $cf;
}
print JSON->new->canonical->encode(\%out), "\n";

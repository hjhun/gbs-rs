#!/usr/bin/perl
# Oracle for the Rust port of Build::Rpm::parse.
# usage: rpmspec_oracle.pl ARCH SPEC... ; prints {path: parse-result} as JSON.
use strict;
use warnings;
use lib '/usr/lib/build';
use Build;
use JSON;

my ($arch, @specs) = @ARGV;
my $config = Build::read_config($arch, []);
my %out;
for my $s (@specs) {
  my $r = Build::Rpm::parse($config, $s);
  $out{$s} = $r;
}
print JSON->new->canonical->encode(\%out), "\n";

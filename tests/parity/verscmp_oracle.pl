#!/usr/bin/perl
# usage: verscmp_oracle.pl < pairs ; each input line "a<TAB>b<TAB>dtest"; prints "-1|0|1" per line.
use strict;
use warnings;
use lib '/usr/lib/build';
use Build::Rpm;
while (<STDIN>) {
  chomp;
  my ($a, $b, $d) = split /\t/, $_, 3;
  print Build::Rpm::verscmp($a, $b, $d), "\n";
}

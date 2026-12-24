#!/usr/bin/perl
# What the backup storage has of one server, and what can be restored from it.
#   storage-state.pl summary         one line: <oldest moment> <stored bytes> <ok|gap>
#   storage-state.pl backups         one line each: <label> <type> <start> <stop> <ok|gap>
#   storage-state.pl usable [TIME]   one line: <label> <stop> <timeline to follow> <size of the database>
# Times are seconds since 1970. When something is wrong, it writes a sentence to standard
# error, and as its last line a word for the report, and ends with 1. pgBackRest itself
# answers "ok" to a missing piece of the log, and restores only up to it.
use strict;
use warnings;
use JSON::PP;

my ($want, $time) = @ARGV;
my $server = $ENV{PGBACKREST_STANZA} // die "no server\n";
# As in storage.sh.
$ENV{PGBACKREST_REPO1_STORAGE_CA_FILE} = '/etc/storage-ca.crt' if -s '/etc/storage-ca.crt';

sub fail { my ($word, $text) = @_; print STDERR "$text\n$word\n"; exit 1; }

sub ask {
    my @command = @_;
    open my $out, '-|', 'pgbackrest', '--log-level-console=off', '--log-level-stderr=error', '--output=json', @command
        or fail('storage', 'pgbackrest does not run');
    my $text = do { local $/; <$out> };
    close $out or fail('storage', 'The storage does not answer, or refuses the key.');
    # Error messages in it can hold anything.
    return JSON::PP->new->loose->decode($text || '[]');
}

my $known = ask('info')->[0] or fail('no_backup', "There is no backup of $server.");
# `info` does not end with an error, whatever is wrong.
for my $status (map({ $_->{status} } @{ $known->{repo} // [] }), $known->{status}) {
    my ($code, $text) = ($status->{code} // 0, $status->{message} // '');
    fail('no_backup', "There is no backup of $server.") if $code >= 1 && $code <= 3;
    # With another passphrase the first file is nonsense.
    fail('wrong_passphrase', "The passphrase does not open the backups of $server.")
        if $text =~ /^\[(Format|Crypto|JsonFormat|Checksum)Error\] unable to load info file/;
    fail('storage', 'The backups cannot be read: ' . $text =~ s/[^\x20-\x7e].*//sr) if $code > 3;
}
my @backups = map { {
    label => $_->{label}, type => $_->{type}, size => $_->{info}{size},
    start => $_->{timestamp}{start}, stop => $_->{timestamp}{stop},
    place($_->{archive}{start}),
} } grep { !$_->{error} } @{ $known->{backup} };
fail('no_backup', "There is no good backup of $server.") unless @backups;

# Timeline and number of a file of the log.
sub place {
    my ($timeline, $high, $low) = map { hex } $_[0] =~ /^(.{8})(.{8})(.{8})/;
    return (timeline => $timeline, number => $high * 256 + $low);
}

my $files = ask('repo-ls', '--recurse');
my ($bytes, $newest, %log, %begins) = (0, 0);
for my $path (keys %$files) {
    my $file = $files->{$path};
    next unless ($file->{type} // '') eq 'file';
    $bytes += $file->{size} // 0;
    if ($path =~ m{^archive/[^/]+/([^/]+)/(?:.*/)?([0-9A-F]{24})-[0-9a-f]{40}}) {
        my %place = place($2);
        $log{$1}{ $place{timeline} }{ $place{number} } = $file->{time};
        $newest = $file->{time} if $file->{time} > $newest;
    } elsif ($path =~ m{^archive/[^/]+/[^/]+/([0-9A-F]{8})\.history$}) {
        $begins{ hex $1 } = $file->{time};
    }
}

# The time of the last file before each gap.
my @gaps;
for my $history (values %log) {
    my %older;
    for my $timeline (sort { $a <=> $b } keys %$history) {
        my $here = $history->{$timeline};
        my @numbers = sort { $a <=> $b } keys %$here;
        my $before = $numbers[0] - 1;
        push @gaps, { timeline => $timeline, number => $numbers[0], since => $begins{$timeline} // 0 }
            if %older && !exists $older{$before};
        for my $i (1 .. $#numbers) {
            next if $numbers[$i] == $numbers[ $i - 1 ] + 1;
            push @gaps, { timeline => $timeline, number => $numbers[$i], since => $here->{ $numbers[ $i - 1 ] } };
        }
        %older = (%older, %$here);
    }
}
# Whether a gap lies between this backup and that moment.
sub broken {
    my ($backup, $until) = @_;
    return scalar grep {
        $_->{since} < $until && ($_->{timeline} > $backup->{timeline}
            || $_->{timeline} == $backup->{timeline} && $_->{number} > $backup->{number})
    } @gaps;
}

@backups = sort { $a->{stop} <=> $b->{stop} } @backups;
my @whole = grep { !broken($_, 9e15) } @backups;
if ($want eq 'summary') {
    my $oldest = (@whole ? $whole[0] : $backups[-1])->{stop};
    print join(' ', $oldest, $bytes, @whole ? 'ok' : 'gap'), "\n";
} elsif ($want eq 'backups') {
    print join(' ', @$_{qw(label type start stop)}, broken($_, 9e15) ? 'gap' : 'ok'), "\n" for @backups;
} elsif ($want eq 'usable') {
    my $until = $time // 9e15;
    my ($backup) = reverse grep { $_->{stop} <= $until } @backups;
    fail('too_old', 'The oldest backup is from ' . gmtime($backups[0]{stop}) . ' UTC, so that moment cannot be restored.') unless $backup;
    fail('too_new', 'The newest change in the storage is from ' . gmtime($newest) . ' UTC. Use --newest.')
        if defined $time && $time > $newest;
    fail('gap', 'A piece of the log is missing between the backup and that moment.') if broken($backup, $until);
    # Every restore begins a new timeline. The moment is on the one that was in use then.
    my $timeline = 'latest';
    if (defined $time) {
        $timeline = $backup->{timeline};
        for (keys %begins) { $timeline = $_ if $_ > $timeline && $begins{$_} <= $time }
        $timeline = 'current' if $timeline == $backup->{timeline};
    }
    print "$backup->{label} $backup->{stop} $timeline $backup->{size}\n";
} else {
    die "unknown: $want\n";
}

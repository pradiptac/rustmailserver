#!/usr/bin/perl
# What the backup storage has of one server, and what can be restored from it.
#   storage-state.pl summary                 one line: <oldest moment> <stored bytes> <ok|gap>
#   storage-state.pl backups [TIME]          those that lead to it, the newest first: <label> <stop>
#   storage-state.pl usable [TIME] [LABEL]   one line: <label> <stop> <timeline to follow>
#                                            <size of the database> <number of that timeline>
#                                            <number of files of the log to repeat>.
#                                            Without LABEL the newest backup that can be used
#   storage-state.pl before NAME             where the file NAME of the log is, then one line
#                                            each: the files before it, the last one first
# Times are seconds since 1970; without one, or with `newest`, the newest change. When something is wrong, it writes a sentence to standard
# error, and as its last line a word for the report, and ends with 1. pgBackRest itself
# answers "ok" to a missing piece of the log, and restores only up to it.
use strict;
use warnings;
use JSON::PP;

my ($want, $time, $wanted) = @ARGV;
my $name = $time // '';
undef $time if $name eq 'newest';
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
# The folder of each database in the archive. An upgrade of PostgreSQL begins a new one.
my %archive = map { $_->{id} => "$_->{version}-$_->{id}" } @{ $known->{db} };
my @backups = map { {
    archive => $archive{ $_->{database}{id} }, end => position($_->{lsn}{stop}),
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

sub position { my ($high, $low) = map { hex } split m{/}, $_[0]; return $high * 2**32 + $low }

my $files = ask('repo-ls', '--recurse');
my ($bytes, $newest, %log, %begins, %path) = (0, 0);
for my $path (keys %$files) {
    my $file = $files->{$path};
    next unless ($file->{type} // '') eq 'file';
    $bytes += $file->{size} // 0;
    if ($path =~ m{^archive/[^/]+/([^/]+)/(?:.*/)?([0-9A-F]{24})-[0-9a-f]{40}}) {
        $path{$1}{$2} = $path;
        my %place = place($2);
        $log{$1}{ $place{timeline} }{ $place{number} } = $file->{time};
        $newest = $file->{time} if $file->{time} > $newest;
    } elsif ($path =~ m{^archive/[^/]+/([^/]+)/([0-9A-F]{8})\.history$}) {
        $begins{$1}{ hex $2 } = $file->{time};
    }
}

# The time of the last file before each gap.
my @gaps;
for my $archive (keys %log) {
    my ($history, %older) = $log{$archive};
    for my $timeline (sort { $a <=> $b } keys %$history) {
        my $here = $history->{$timeline};
        my @numbers = sort { $a <=> $b } keys %$here;
        my $before = $numbers[0] - 1;
        push @gaps, { archive => $archive, timeline => $timeline, number => $numbers[0], since => $begins{$archive}{$timeline} // 0 }
            if %older && !exists $older{$before};
        for my $i (1 .. $#numbers) {
            next if $numbers[$i] == $numbers[ $i - 1 ] + 1;
            push @gaps, { archive => $archive, timeline => $timeline, number => $numbers[$i], since => $here->{ $numbers[ $i - 1 ] } };
        }
        %older = (%older, %$here);
    }
}
# Whether a gap lies between this backup and that moment.
sub broken {
    my ($backup, $until) = @_;
    return scalar grep {
        $_->{archive} eq $backup->{archive} && $_->{since} < $until && ($_->{timeline} > $backup->{timeline}
            || $_->{timeline} == $backup->{timeline} && $_->{number} > $backup->{number})
    } @gaps;
}

# Every restore begins a new timeline, and a moment is on the one that was in use then.
sub timeline_of {
    my ($archive, $timeline, $until) = @_;
    my $begins = $begins{$archive};
    for (keys %$begins) { $timeline = $_ if $_ > $timeline && $begins->{$_} <= $until }
    return $timeline;
}
# The timelines that lead to this one, each with the position where it was left.
my %parents;
sub parents {
    my ($archive, $timeline) = @_;
    return $parents{"$archive $timeline"} //= do {
        my %left;
        if (exists +($begins{$archive} // {})->{$timeline}) {
            my $file = sprintf 'archive/%s/%s/%08X.history', $server, $archive, $timeline;
            open my $out, '-|', 'pgbackrest', '--log-level-console=off', '--log-level-stderr=error', 'repo-get', $file
                or fail('storage', 'pgbackrest does not run');
            while (my $line = <$out>) { $left{$1} = position($2) if $line =~ m{^\s*(\d+)\s+([0-9A-F]+/[0-9A-F]+)} }
            close $out or fail('storage', "The storage does not give $file.");
        }
        \%left;
    };
}
# The archive that was in use at that moment: the last one that had begun.
sub archive_of {
    my ($until, $found, $last) = (@_, '', 0);
    for my $archive (keys %log) {
        my ($number) = $archive =~ /-(\d+)$/ or next;
        my ($first) = sort { $a <=> $b } map { values %$_ } values %{ $log{$archive} };
        ($found, $last) = ($archive, $number) if $number > $last && $first <= $until;
    }
    return $found;
}
# Whether the log leads from this backup to that moment. A restore to an earlier moment
# leaves what came after it, and with it the backups that were made there.
sub leads {
    my ($backup, $until) = @_;
    return 0 if $backup->{archive} ne archive_of($until);
    my $timeline = timeline_of(@$backup{qw(archive timeline)}, $until);
    return 1 if $timeline == $backup->{timeline};
    my $left = parents($backup->{archive}, $timeline)->{ $backup->{timeline} };
    return defined $left && $backup->{end} <= $left;
}
# How many files of the log a restore repeats. The moment is in the first one that was handed
# over after it.
sub files {
    my ($backup, $timeline, $until) = @_;
    my $here = ($log{ $backup->{archive} } // {})->{$timeline} // {};
    my $last = $backup->{number};
    # Just after a restore, the new history has no file yet: then up to where the older were left.
    my $left = $timeline == $backup->{timeline} ? {} : parents($backup->{archive}, $timeline);
    for (map { int($_ / 2**24) } values %$left) { $last = $_ if $_ > $last }
    for my $number (sort { $a <=> $b } grep { $_ >= $last } keys %$here) {
        $last = $number;
        last if $here->{$number} > $until;
    }
    return $last - $backup->{number} + 1;
}

@backups = sort { $a->{stop} <=> $b->{stop} } @backups;
my @whole = grep { !broken($_, 9e15) } @backups;
if ($want eq 'summary') {
    my $oldest = (@whole ? $whole[0] : $backups[-1])->{stop};
    print join(' ', $oldest, $bytes, (grep { leads($_, 9e15) } @whole) ? 'ok' : 'gap'), "\n";
} elsif ($want eq 'backups') {
    my $until = $time // 9e15;
    print "$_->{label} $_->{stop}\n"
        for reverse grep { $_->{stop} <= $until && !broken($_, $until) && leads($_, $until) } @backups;
} elsif ($want eq 'usable') {
    my $until = $time // 9e15;
    fail('no_backup', "There is no good backup $wanted.") if $wanted && !grep { $_->{label} eq $wanted } @backups;
    my @before = reverse grep { $_->{stop} <= $until } @backups;
    fail('too_old', 'The oldest backup is from ' . gmtime($backups[0]{stop}) . ' UTC, so that moment cannot be restored.') unless @before;
    @before = grep { $_->{label} eq $wanted } @before if $wanted;
    fail('too_old', "The backup $wanted is from after that moment.") unless @before;
    fail('too_new', 'That moment is in the future. Times are in UTC, and now it is ' . gmtime() . ' UTC.')
        if defined $time && $time > time;
    # Whoever hears of --newest here takes it, and has the mistake again.
    fail('too_new', 'The log up to that moment is not in the storage yet. It ends at ' . gmtime($newest)
        . " UTC. Wait a minute, then start the same command again.\n--newest is not the same: it would also bring back"
        . ' the mistake that you want to undo. It is right only if the database itself is lost.')
        if defined $time && $time > $newest;
    my ($backup) = grep { leads($_, $until) } @before;
    fail('left', 'The log does not lead from ' . ($wanted ? "the backup $wanted" : 'any backup')
        . ' to that moment: an earlier restore went back to before it, or PostgreSQL was upgraded.') unless $backup;
    fail('gap', 'A piece of the log is missing between the backup and that moment.') if broken($backup, $until);
    my $number = timeline_of(@$backup{qw(archive timeline)}, $until);
    my $timeline = !defined $time ? 'latest' : $number == $backup->{timeline} ? 'current' : $number;
    print "$backup->{label} $backup->{stop} $timeline $backup->{size} $number ", files($backup, $number, $until), "\n";
} elsif ($want eq 'before') {
    my %asked = place($name);
    my ($archive) = grep { exists $path{$_}{$name} } sort { $path{$b}{$name} cmp $path{$a}{$name} } keys %path;
    fail('gap', "The storage has no file $name.") unless $archive;
    print "$path{$archive}{$name}\n";
    # As PostgreSQL does it: from the newest timeline on which the file can be.
    my $left = parents($archive, $asked{timeline});
    my @timelines = ($asked{timeline}, sort { $b <=> $a } keys %$left);
    for (my $number = $asked{number} - 1; $number > 0; $number--) {
        shift @timelines while @timelines > 1 && $number < int($left->{ $timelines[1] } / 2**24);
        my $file = sprintf '%08X%08X%08X', $timelines[0], int($number / 256), $number % 256;
        last unless exists $path{$archive}{$file};
        print "$file\n";
    }
} else {
    die "unknown: $want\n";
}

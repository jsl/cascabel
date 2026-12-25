# Forwards a TCP port on 127.0.0.1: the first COUNT connections to FIRST, all later ones to REST. So the
# address that was checked leads to another server afterwards. For scripts/check-pages.sh.
# perl forward.pl PORT COUNT FIRST REST
use strict; use warnings;
use IO::Socket::INET; use IO::Select;
my ($port, $count, $first, $rest) = @ARGV;
my $listener = IO::Socket::INET->new(LocalAddr => "127.0.0.1", LocalPort => $port, Listen => 64, ReuseAddr => 1) or die "listen: $!";
$SIG{CHLD} = "IGNORE"; $| = 1;
for (my $n = 1; my $client = $listener->accept; $n++) {
    my $target = $n <= $count ? $first : $rest;
    print "connection $n to $target\n";
    if (fork) { close $client; next; }
    close $listener;
    my $server = IO::Socket::INET->new(PeerAddr => "127.0.0.1", PeerPort => $target) or exit 1;
    my $both = IO::Select->new($client, $server);
    while (1) {
        for my $from ($both->can_read) {
            exit 0 unless sysread $from, my $data, 65536;
            my $to = $from == $client ? $server : $client;
            for (my $done = 0; $done < length $data;) { $done += syswrite($to, $data, length($data) - $done, $done) // exit 0; }
        }
    }
}

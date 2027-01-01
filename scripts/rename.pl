# Renames winit to windo in the contents of files. Run by `rename.sh`, which passes the names of the
# crates (`core|x11|...`) in `CRATES`. `perl -p` runs this once per file, with its contents in `$_`.

BEGIN {
    $crates = qr/$ENV{CRATES}/;
    $upstream = qr{
        (?:github|raw\.githubusercontent)\.com/rust-windowing/winit\b[^\s)>"]*
        | rust-windowing\.github\.io/winit\b[^\s)>"]*
        | The\ winit\ contributors
    }x;
}

# Paths to crates, which are the only thing to rename in code.
sub code {
    my ($s) = @_;
    $s =~ s/\bwinit(?=::|_(?:$crates)\b)/windo/g;
    return $s;
}

sub text {
    my ($s) = @_;
    $s =~ s{($upstream)|rust-windowing/winit\b}{$1 // "DioxusLabs/windo"}ge;
    $s = code($s);
    $s =~ s/\bwinits\b/windo's/g;
    $s =~ s{($upstream)|\b([Ww])init\b}{$1 // "$2indo"}ge;
    return $s;
}

# Strings also have names like `WinitView` (Objective-C classes) and `--__winit_safe_area`.
sub string {
    my $s = text(@_);
    $s =~ s{($upstream)|([Ww])init}{$1 // "$2indo"}ge;
    return $s;
}

if ($ARGV =~ /\.rs$/) {
    s{
        (?<comment> //[^\n]* | /\*.*?\*/ )
        | (?<string> \br(?<hashes>\#*)".*?"\g{hashes} | "(?:[^"\\]|\\.)*" )
        | (?<char> '(?:[^'\\\n]|\\[^\n])' )
        | (?<code> (?:(?!//|/\*|"|'|\br\#*").)+ | . )
    }{
        defined $+{comment} ? text($+{comment})
            : defined $+{string} ? string($+{string})
            : defined $+{char} ? $+{char}
            : code($+{code})
    }gsex;
} elsif ($ARGV eq "CHANGELOG.md") {
    # Only the links to our changelog, not past releases.
    s{^(\[[^\]]+\]: )(.*)$}{$1 . text($2)}gme;
} else {
    # These point to our own repository.
    s{^(repository = "https://github\.com/)rust-windowing/winit"}{$1DioxusLabs/windo"}gm;
    s{rust-windowing/winit/blob/master/FEATURES\.md}{DioxusLabs/windo/blob/main/FEATURES.md}g;
    $_ = text($_);
}

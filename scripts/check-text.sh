#!/usr/bin/env bash
# Stops what must not enter the repository: Russian outside its places, home paths, private
# addresses, keys. Run: bash scripts/check-text.sh [--self-test]
set -euo pipefail

# Cyrillic, written as UTF-8 bytes so this file passes its own check.
cyrillic='[\xD0-\xD3][\x80-\xBF]'
# A real account name after Users\ or /home/; placeholders in <>, [], %% or $ do not match.
home='([Cc]:[\\/]+Users[\\/]+|/home/)(?!(runner|user|name|Public|Default)\b)[A-Za-z0-9\x80-\xFF]'
email='[A-Za-z0-9._%+-]+@(?!(users\.noreply\.github\.com|example\.(com|org)))[A-Za-z0-9-]+\.[A-Za-z]{2,}'
secret='gh[pousr]_[A-Za-z0-9]{30}|github_pat_[A-Za-z0-9_]{30}|AKIA[0-9A-Z]{16}|sk-[A-Za-z0-9_-]{24}|-----BEGIN [A-Z ]*PRIVATE KEY'

has() { LC_ALL=C grep -nIP -- "$1" "$2"; }

if [ "${1:-}" = "--self-test" ]; then
    t=$(mktemp); trap 'rm -f "$t"' EXIT
    expect() { # pattern, text (printf escapes), yes|no
        printf "$2\n" > "$t"
        if has "$1" "$t" > /dev/null; then got=yes; else got=no; fi
        [ "$got" = "$3" ] || { echo "self-test: '$2' gave $got, wanted $3" >&2; exit 1; }
    }
    expect "$cyrillic" '\xd0\x9f\xd1\x80' yes
    expect "$cyrillic" 'plain text' no
    expect "$home" 'C:\\Users\\somebody\\file' yes
    expect "$home" 'C:\\Users\\<name>\\' no
    expect "$home" 'C:\\Users\\[USER_ASCII]\\' no
    expect "$email" 'a.person@mail.test' yes
    expect "$email" 'a.person@example.com' no
    expect "$secret" "ghp_$(printf 'a%.0s' {1..36})" yes
    echo "self-test ok"
    exit 0
fi

cd "$(git rev-parse --show-toplevel)"
bad=0
while IFS= read -r -d '' f; do
    [ -f "$f" ] || continue
    case "$f" in
        Cargo.lock) continue ;;
        crates/*/lang/* | crates/core/data/* | */fixtures/*) ;;
        *) if has "$cyrillic" "$f"; then echo "^ $f: English only here"; bad=1; fi ;;
    esac
    case "$f" in
        scripts/check-text.sh) ;;
        */fixtures/*) if has "$secret" "$f"; then echo "^ $f: looks like a key"; bad=1; fi ;;
        *)
            if has "$home" "$f"; then echo "^ $f: somebody's home folder"; bad=1; fi
            if has "$email" "$f"; then echo "^ $f: an email address"; bad=1; fi
            if has "$secret" "$f"; then echo "^ $f: looks like a key"; bad=1; fi
            ;;
    esac
done < <(git ls-files -z --cached --others --exclude-standard)
[ "$bad" = 0 ] && echo "text ok"
exit "$bad"

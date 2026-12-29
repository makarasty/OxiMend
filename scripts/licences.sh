#!/usr/bin/env bash
# Writes the licences of everything that is linked into the two programs. Run after a build, which has fetched
# the sources: bash scripts/licences.sh <file>
set -euo pipefail
out=$1
cd "$(git rev-parse --show-toplevel)"

sources=$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/ | tr -d '\r')
crates=$(cargo tree --locked -p mend-app -p mend-worker -e normal --target x86_64-pc-windows-msvc \
    --color never --prefix none --format '{p}|{l}' | sed 's/ (\*)$//; s/ (proc-macro)//' | tr -d '\r' | sort -u | grep '|' | grep -v '^mend-')

declare -A seen
part() { printf '\n%s\n%s\n\n' "$(printf '=%.0s' {1..80})" "$1"; }
{
    echo "OxiMend contains the work of others. Here is whose, and under which licence. Where a crate offers several,"
    echo "deny.toml names the ones we take. Slint is used under its royalty-free licence."
    part "The Rust standard library, MIT OR Apache-2.0"
    # The toolchain comes without its licence files. The text is the same as in the crates.
    echo "Copyright (c) The Rust Project Contributors. The text of the MIT licence stands with many crates below."
    part "Phosphor Icons, MIT"
    cat crates/app/ui/icons/LICENSE
    while IFS='|' read -r crate licence; do
        part "$crate, $licence"
        while IFS= read -r text; do
            sum=$(tr -d '\r' < "$text" | sha256sum)
            if [ -n "${seen[$sum]:-}" ]; then echo "The same text as for ${seen[$sum]}."; continue; fi
            seen[$sum]=$crate
            cat "$text"
        done < <(find $(sed "s|$|${crate/ v/-}|" <<< "$sources") -maxdepth 2 -type f \
            \( -iname 'licen[cs]e*' -o -iname 'copying*' -o -iname 'notice*' -o -iname 'copyright*' \) 2> /dev/null | sort)
    done <<< "$crates"
} > "$out"
echo "$(wc -l <<< "$crates") crates"

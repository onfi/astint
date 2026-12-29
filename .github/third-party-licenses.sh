#!/usr/bin/env bash
# Prints the licenses of everything compiled into the binary. They ask to be distributed along with it.
set -euo pipefail

declare -A users texts
add() { # name, file
  local sum
  sum=$(tr -d '\r' < "$2" | sha256sum)
  users[$sum]+="  $1"$'\n'
  texts[$sum]=$2
}

shipped=$(cargo tree --locked --edges normal --target all --prefix none --no-dedupe | awk '{ print $1, substr($2, 2) }' | sort -u)
packages=$(cargo metadata --locked --format-version 1 | jq -r '.packages[] | select(.source) | "\(.name) \(.version)\t\(.manifest_path | rtrimstr("/Cargo.toml"))"')

while IFS=$'\t' read -r name dir; do
  grep -qxF "$name" <<< "$shipped" || continue
  files=$(find "$dir" -maxdepth 1 -type f \( -iname 'licen[sc]e*' -o -iname 'unlicense*' -o -iname 'copying*' -o -iname 'copyright*' -o -iname 'notice*' \) | sort)
  if [ -z "$files" ]; then
    echo "$name has no license file: add its license by hand" >&2
    exit 1
  fi
  while read -r f; do add "$name" "$f"; done <<< "$files"
done <<< "$packages"

echo "astint includes the following software."
for sum in "${!texts[@]}"; do
  printf '%s\t%s\n' "$(head -n 1 <<< "${users[$sum]}")" "$sum"
done | sort | cut -f 2 | while read -r sum; do
  printf '\n%s\n%s\n' "================================================================================" "${users[$sum]}"
  tr -d '\r' < "${texts[$sum]}"
done

for f in languages/spec/licenses/*.txt; do
  printf '\n%s\n  The grammar of %s\n\n' "================================================================================" "$(basename "$f" .txt)"
  tr -d '\r' < "$f"
done

printf '\n%s\n  The Rust standard library\n\n' "================================================================================"
# The page lists the copyright holders. Tags are dropped to match the rest of this file
sed -E -e 's/<[^>]*>//g' -e 's/&(lt|#60);/</g; s/&(gt|#62);/>/g; s/&(quot|#34);/"/g; s/&(apos|#39|#x27);/'"'"'/g; s/&(amp|#38);/\&/g' "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" | cat -s

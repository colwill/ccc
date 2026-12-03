#!/usr/bin/env bash
# Names a release's plugin builds and writes the plugins.json `ccc add` reads.
#
#   scripts/plugins-manifest.sh <dir> <ccc-version>
#
# <dir> holds each plugin build staged as `plugin-<name>-<platform>[.exe]` - the platform as
# ccc names it, `linux-x86_64`, `macos-aarch64`, `windows-x86_64`. Each plugin's build for
# $PROBE (linux-x86_64 unless set) must run here: it is asked what it is (`--ccc-plugin`), and
# its answer - version, protocol, commands, requirements - is what the manifest lists. Every
# build is then renamed `ccc-<name>-<version>-<platform>[.exe]` and listed with its size and
# sha256, which `ccc add` checks before it runs anything it fetched.
#
# Needs bash, jq and sha256sum.
set -euo pipefail

dir="${1:?usage: plugins-manifest.sh <dir> <ccc-version>}"
ccc_version="${2:?usage: plugins-manifest.sh <dir> <ccc-version>}"
probe="${PROBE:-linux-x86_64}"
cd "$dir"

shopt -s nullglob
probes=(plugin-*-"$probe")
if [ ${#probes[@]} -eq 0 ]; then
  echo "plugins-manifest: no plugin-*-$probe build in $dir to ask what each plugin is" >&2
  exit 1
fi

entries=()
for p in "${probes[@]}"; do
  name="${p#plugin-}"
  name="${name%-"$probe"}"
  chmod +x "$p"
  info="$(./"$p" --ccc-plugin)"
  said="$(jq -r .name <<<"$info")"
  if [ "$said" != "$name" ]; then
    echo "plugins-manifest: $p says it is '$said', not '$name'" >&2
    exit 1
  fi
  version="$(jq -r .version <<<"$info")"
  assets='{}'
  for f in plugin-"$name"-*; do
    rest="${f#plugin-"$name"-}"
    platform="${rest%.exe}"
    # a plugin whose name runs on past this one's (`edit` and `edit-x`) is not this one's build
    case "$platform" in *-*-*) continue ;; esac
    final="ccc-$name-$version-$rest"
    mv "$f" "$final"
    sha="$(sha256sum "$final" | cut -d' ' -f1)"
    size="$(wc -c < "$final" | tr -d ' ')"
    assets="$(jq --arg p "$platform" --arg f "$final" --arg s "$sha" --argjson n "$size" \
      '. + {($p): {file: $f, sha256: $s, size: $n}}' <<<"$assets")"
  done
  entries+=("$(jq --argjson a "$assets" '. + {assets: $a}' <<<"$info")")
  echo "plugins-manifest: $name $version for $(jq -r 'keys | join(", ")' <<<"$assets")" >&2
done

printf '%s\n' "${entries[@]}" \
  | jq -s --arg c "$ccc_version" '{schema: "ccc-plugins/1", ccc: $c, plugins: .}' > plugins.json
echo "plugins-manifest: wrote $dir/plugins.json" >&2

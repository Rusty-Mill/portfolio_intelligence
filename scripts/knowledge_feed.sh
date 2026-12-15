#!/bin/sh
# Feed the workbench Knowledge view from saved exports (no live connection; D99).
# Usage: knowledge_feed.sh PORTFOLIO_CLI POLICY_JSON EXPORT_DIR OUT_DIR
#   EXPORT_DIR/knowledge/<scope>/conversations.json   ChatGPT export  (scope = directory name)
#   EXPORT_DIR/knowledge/<scope>/*.md                 markdown files   (same scope)
#   EXPORT_DIR/memory/<label>.json                    one saved remind_me_search envelope (optional)
# Writes OUT_DIR/knowledge.json, memory.json and knowledge.sources.json (a manifest whose paths sit
# beside it). Everything is built in a private staging dir and published only if every step passed,
# so a failed run leaves the last good files alone; files are replaced by rename, never written
# through an existing link, and the database (all scopes) is never published. Merge its "sources" into the real manifest. POLICY_JSON must list the
# scopes in knowledge_scopes / memory_scopes: ungranted ones are dropped by the readers.
set -eu
[ $# -eq 4 ] || { sed -n '2,9p' "$0" >&2; exit 2; }
cli=$1 policy=$2 in=$3 out=$4
umask 077
mkdir -p "$out"
stage=$(mktemp -d "$out/.stage.XXXXXX")
trap 'rm -rf "$stage"' EXIT
db=$stage/knowledge.db
entries=
for d in "$in"/knowledge/*/; do
  [ -d "$d" ] || continue
  scope=$(basename "$d")
  [ -f "$d/conversations.json" ] && "$cli" knowledge-import "$db" "$scope" chatgpt "$d/conversations.json" >/dev/null
  for f in "$d"*.md; do
    [ -f "$f" ] && "$cli" knowledge-import "$db" "$scope" markdown "$f" >/dev/null
  done
done
if [ -f "$db" ]; then
  "$cli" knowledge-read "$db" "$policy" >"$stage/knowledge.json"
  entries='{"id":"knowledge","label":"Imported knowledge","kind":"knowledge","path":"knowledge.json"}'
fi
set -- "$in"/memory/*.json
if [ -f "$1" ]; then
  [ $# -eq 1 ] || { echo "knowledge_feed: more than one file in $in/memory (the manifest allows one memory source)" >&2; exit 1; }
  label=$(basename "$1" .json)
  "$cli" memory-read "$policy" "$1" "$label" >"$stage/memory.json"
  entries="${entries:+$entries,}"'{"id":"memory","label":"Memories","kind":"memory","path":"memory.json"}'
fi
printf '{"contract":"portfolio-workbench-sources-v1","sources":[%s]}\n' "$entries" >"$stage/knowledge.sources.json"
# Publish: data files first, the manifest last; drop a file the new manifest no longer names.
for f in knowledge.json memory.json; do
  if [ -f "$stage/$f" ]; then mv -f "$stage/$f" "$out/$f"; else rm -f "$out/$f"; fi
done
mv -f "$stage/knowledge.sources.json" "$out/knowledge.sources.json"

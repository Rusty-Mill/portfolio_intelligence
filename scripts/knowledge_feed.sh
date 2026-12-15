#!/bin/sh
# Feed the workbench Knowledge view from saved exports (no live connection; D99).
# Usage: knowledge_feed.sh PORTFOLIO_CLI POLICY_JSON EXPORT_DIR OUT_DIR
#   EXPORT_DIR/knowledge/<scope>/conversations.json   ChatGPT export  (scope = directory name)
#   EXPORT_DIR/knowledge/<scope>/*.md                 markdown files   (same scope)
#   EXPORT_DIR/memory/<label>.json                    one saved remind_me_search envelope (optional)
# Writes OUT_DIR/knowledge.db, knowledge.json, memory.json and knowledge.sources.json (a manifest
# whose paths sit beside it). Merge its "sources" into the real manifest. POLICY_JSON must list the
# scopes in knowledge_scopes / memory_scopes: ungranted ones are dropped by the readers.
set -eu
[ $# -eq 4 ] || { sed -n '2,9p' "$0" >&2; exit 2; }
cli=$1 policy=$2 in=$3 out=$4
mkdir -p "$out"
db=$out/knowledge.db
rm -f "$db"   # rebuilt each run from the exports; imports are idempotent per document anyway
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
  "$cli" knowledge-read "$db" "$policy" >"$out/knowledge.json"
  entries='{"id":"knowledge","label":"Imported knowledge","kind":"knowledge","path":"knowledge.json"}'
fi
set -- "$in"/memory/*.json
if [ -f "$1" ]; then
  [ $# -eq 1 ] || { echo "knowledge_feed: more than one file in $in/memory (the manifest allows one memory source)" >&2; exit 1; }
  label=$(basename "$1" .json)
  "$cli" memory-read "$policy" "$1" "$label" >"$out/memory.json"
  entries="${entries:+$entries,}"'{"id":"memory","label":"Memories","kind":"memory","path":"memory.json"}'
fi
printf '{"contract":"portfolio-workbench-sources-v1","sources":[%s]}\n' "$entries" >"$out/knowledge.sources.json"

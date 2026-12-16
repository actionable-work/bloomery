#!/usr/bin/env bash
# Copy only portable measurements and reports into a fresh dated directory.
set -euo pipefail
results=$1
archive=$2
run=$3
mkdir "$archive/$run"
cp -r "$results/raw" "$results/meta.json" "$results/current.md" "$archive/$run/"
cp "$results/current.md" "$archive/latest.md"
cd "$archive"
{
	echo '# Weekly benchmarks'
	echo
	echo '[Latest summary](latest.md)'
	echo
	for report in ????-??-??-*/current.md; do
		printf -- '- [%s](%s)\n' "${report%/*}" "$report"
	done | sort -Vr
} >README.md

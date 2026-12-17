#!/usr/bin/env bash
set -euo pipefail

files=(
  src/kernel/mod.rs
  src/arch/mod.rs
  src/arch/riscv32.rs
)

lines=$(awk 'END { print NR }' "${files[@]}")
limit=715

echo "Kernel + arch: ${lines}/${limit} linhas físicas"

if (( lines > limit )); then
  echo "Erro: o limite de linhas físicas foi excedido." >&2
  exit 1
fi

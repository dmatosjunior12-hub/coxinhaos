#!/usr/bin/env bash
set -euo pipefail

# Source budget (effective Rust lines) and release ELF size are separate gates.
# Tetos do ESTÁGIO ATUAL (Est. 1). Suba junto com o ROADMAP, no mesmo commit
# (Est.1: 700 SLOC). O limite de ELF é o tamanho do ARQUIVO ELF, não flash.
readonly source_limit=700
readonly elf_limit_bytes=$((72 * 1024))
readonly elf=target/riscv32imac-unknown-none-elf/release/coxinhaos

if ! command -v cloc >/dev/null 2>&1; then
  echo "cloc is required to measure effective Rust lines" >&2
  exit 2
fi
if [[ ! -f "$elf" ]]; then
  echo "release ELF not found: $elf" >&2
  exit 2
fi

source_lines=$(cloc --quiet --include-lang=Rust --json crates/kernel/src crates/arch-riscv/src crates/platform-qemu/src crates/platform/src crates/arch/src crates/syscall-abi/src \
  | python3 -c 'import json, sys; print(json.load(sys.stdin)["SUM"]["code"])')
elf_bytes=$(stat -c %s "$elf")

printf 'Kernel + arch + platform: %s/%s effective Rust lines\n' "$source_lines" "$source_limit"
printf 'Release ELF: %s/%s bytes\n' "$elf_bytes" "$elf_limit_bytes"

if (( source_lines > source_limit )); then
  echo "Error: effective Rust line budget exceeded" >&2
  exit 1
fi
if (( elf_bytes > elf_limit_bytes )); then
  echo "Error: release ELF byte budget exceeded" >&2
  exit 1
fi

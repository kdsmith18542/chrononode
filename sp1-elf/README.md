# SP1 guest ELF (optional, offline build)

Real SP1 proving needs the compiled guest program in this directory. The
guest cannot be built by plain `cargo build` — the workspace excludes
`crates/chrononode-zkvm-program`, and it requires the Succinct toolchain.

## Exact build command (run where the toolchain is installed)

```bash
(cd crates/chrononode-zkvm-program && cargo prove build)
cp crates/chrononode-zkvm-program/target/elf-compilation/riscv64im-succinct-zkvm-elf/release/chrononode-zkvm-program \
   sp1-elf/chrononode-zkvm-program
```

Then either keep the file at `sp1-elf/chrononode-zkvm-program` for the
Docker build (the image sets
`CHRONONODE_SP1_ELF=/usr/local/share/chrononode/elf/chrononode-zkvm-program`),
or point the node at it:

```bash
export CHRONONODE_SP1_ELF=/absolute/path/to/sp1-elf/chrononode-zkvm-program
# alternative: [zkvm] sp1_elf_path in config.toml (env wins)
```

## Fail-loud behavior

`prove --zkvm sp1` without `--mock` fails fast instead of producing a
silent mock proof when:

- the binary was built without `--features zkvm`, or
- `CHRONONODE_SP1_ELF` / `[zkvm] sp1_elf_path` is unset or unreadable, or
- the resolved ELF is empty.

Mock proofs stay available only via the explicit opt-ins: CLI `--mock`,
API `?mock=true` (requires BOTH server `[zkvm] use_mock_verifier=true`
AND `CHRONONODE_ALLOW_MOCK_SP1=1`; an absent `?mock=` param never defaults
to mock, the server logs a warning whenever a mock proof is served, and
`?mock=true` without both flags is rejected with 400), and
`CHRONONODE_ALLOW_MOCK_SP1=1` for verification. Mock proofs do
not need the ELF. This is the pre-production SP1 track — see `TODO.md`.

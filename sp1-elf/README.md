# SP1 guest ELF (optional)

Drop the SP1 guest program artifact in this directory before building the
Docker image to enable real zkVM proof generation inside the container:

```bash
(cd crates/chrononode-zkvm-program && cargo prove build)
cp crates/chrononode-zkvm-program/target/elf-compilation/riscv64im-succinct-zkvm-elf/release/chrononode-zkvm-program \
   sp1-elf/chrononode-zkvm-program
docker build -t chrononode .
```

The image sets `CHRONONODE_SP1_ELF=/usr/local/share/chrononode/elf/chrononode-zkvm-program`.
Mock proofs do not need the ELF. This is the pre-production SP1 track —
see `TODO.md`.

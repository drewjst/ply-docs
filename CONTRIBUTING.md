# Contribute to Ply

Bug reports, false drift reports, and pull requests are welcome. For a large change, open an issue first, because [docs/ROADMAP.md](./docs/ROADMAP.md) lists what is planned and what is out of scope.

## Report a bug

In the issue, include the output of `ply --version`, the command that you ran, and the smallest doc and source file that show the problem. For false drift, include the code before and after the edit.

To report a vulnerability, see [SECURITY.md](./SECURITY.md).

## Set up

To build Ply and run its checks, install the following tools:

- Rust, through `rustup`. The repository pins the toolchain in `rust-toolchain.toml`.
- Node.js and Python 3, which run the tests of the GitHub Action and of the measurement scripts. To change a page under `web/`, use the Node.js version in `.node-version`.

## Make a change

1. Before you edit a file in `crates/`, read the docs that govern it:

   ```bash
   cargo run -q -p ply-cli -- context --for <file>
   ```

2. Make the change, with a test that fails without it.
3. If you change an anchored symbol, check that each doc that cites it is still true, and then run `cargo run -q -p ply-cli -- ack`. Commit `.ply/anchors.lock` with the change.
4. Run every check. CI runs the same script:

   ```bash
   scripts/check.sh
   ```

5. Open a pull request against `main`. Ply comments on it with the docs that the change affects.

To change a page or a component under `web/`, read [web/AGENTS.md](./web/AGENTS.md) first. It says where a component comes from and which packages a page can use.

A change to a doc in `docs/invariants/` needs a maintainer's approval, so ask in an issue first. [AGENTS.md](./AGENTS.md) lists the other rules of this repository. They apply to people and to coding agents.

## License

Contributions are licensed under `Apache-2.0`, as section 5 of the [license](./LICENSE) says. There is no contributor license agreement.

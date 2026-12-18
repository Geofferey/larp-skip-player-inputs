# Skip Player Account

A standalone native mod for LARP-based runners (Vodka, LarpCity and other forks) that will skip GTA VI's first
screen, the blank one with **ACCOUNT PICKER** and **PLAYER** in the corner, and continue as PLAYER without anything
being pressed.

> **This is step 1: it only watches.** It changes nothing in the game. It logs the start screen's internal state so
> the screen's own code can be found for step 2, the actual skip.

## Install

1. Build it (below), or take `larp_skip_player_account.dll` from a release.
2. Put it in `<runner>\mods\` next to the runner exe (for example beside `vodka.exe`). Create `mods` if needed.
3. Start the game through the runner, wait on the ACCOUNT PICKER / PLAYER screen for a few seconds, then press A
   (or Shift) as usual and play on until the main menu.
4. Send `mods\larp-skip-player-account.log`.

`LARP_SKIP_PLAYER_ACCOUNT=0` turns it off. Deleting the DLL removes it.

## Supported build

Only retail `game_scarlett_master.exe` **1.0.2.1** (BLAKE3 `b99f876b74d4a77f…`). The mod checks the game's code at
the places it reads before it reads anything; any other build is left alone.

## How it finds the screen

The game's UI app manager (`fwuiAppManager`) holds a `boot_flow` app. Its state machine keeps a stack of states, the
current one last; on this screen the current state's hash is `0x45116851`. The mod reads that stack every few
milliseconds and logs every change, with each state's vtable and functions as offsets in the exe.

## Build

```
cargo build --release
```

The DLL is `target\release\larp_skip_player_account.dll`. Windows, MSVC target, no dependencies.

## Credits

- The UI app manager, `GetAppState` and the start screen's state hash: ReVIctory (`apps/victory/src/boot_screen.rs`).
- The loader-notification setup: [SavageCore/larp-exit-game](https://github.com/SavageCore/larp-exit-game).

## License

GPL-3.0-or-later. See `LICENSE`.

# Skip Player Account

A standalone native mod for LARP-based runners (Vodka, LarpCity and other forks) that skips GTA VI's first screen,
the blank one with **ACCOUNT PICKER** and **PLAYER** in the corner, and the **Controller Disconnected** message that
would follow. The game goes straight on to loading, without anything being pressed.

## Install

1. Take `larp_skip_player_account.dll` from a release, or build it (below).
2. Put it in the runner's `mods` folder (for Vodka, `%LOCALAPPDATA%\larp\mods`). Create `mods` if needed.
3. Start the game through the runner as usual.

`LARP_SKIP_PLAYER_ACCOUNT=0` turns it off. Deleting the DLL removes it.

## Supported build

Only retail `game_scarlett_master.exe` **1.0.2.1** (BLAKE3 `b99f876b74d4a77f…`). The mod checks every piece of the
game's code it uses before it changes anything; on any other build it does nothing and says so.

## What it does

No input is sent or made up. The mod hooks the main loop's once-a-frame call of the game update and, on the game's
main thread:

1. Waits until the start screen (the `boot_flow` state `0x45116851`) has been up for 300 ms.
2. Hands the screen its own **PLAYER** event through the screen's event handler, as a press does. The screen sets
   its transition into the game.
3. Gives player 1 the controller the game is waiting on. Until a button is held, the game keeps the pad pending; with
   nothing pressed it would later show "Controller Disconnected". The mod takes the pending pad and assigns it to
   player 1 with the game's own functions, the same ones a press leads to.

Then it stops; from then on the hook only forwards.

## Log

Each run writes `larp-skip-player-account.log` beside the DLL, for example:

```
larp-skip-player-account 1.0.0
[   11.50s] PLAYER handed to the start screen; player 1's controller: assigned.
[   11.72s] SKIPPED: the start screen is gone 220 ms after PLAYER; pending controllers now Some(0).
```

## Build

```
cargo build --release
```

The DLL is `target\release\larp_skip_player_account.dll`. Windows, MSVC target, no dependencies.

## Credits

- The UI app manager, `GetAppState` and the start screen's state hash: ReVIctory (`apps/victory/src/boot_screen.rs`).
- The loader-notification setup and the near-allocation for the hook: [SavageCore/larp-exit-game](https://github.com/SavageCore/larp-exit-game).

## License

GPL-3.0-or-later. See `LICENSE`.

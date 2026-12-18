# Skip Player Inputs

A standalone native mod for LARP-based runners (Vodka, LarpCity and other forks) that removes the two presses GTA VI
waits for before it launches fully:

- **The start screen**: the blank screen with **ACCOUNT PICKER** and **PLAYER** in the corner, shown once the shaders
  are compiled. The game waits on it until a key, click or button is pressed.
- **"Controller Disconnected"**: the overlay that otherwise appears while the game loads after that screen is skipped
  ("Connect a controller to play the game"). The game keeps loading behind it but leaves it up until a key or button
  is held.

The game goes straight from the shader compile to loading your most recent save, with nothing pressed. Any keyboard,
mouse or controller works afterwards as usual.

Upgrading from 1.0.0 (`larp_skip_player_account.dll`)? Delete that DLL from `mods`; with both there, both load.

## Install

1. Take `larp_skip_player_inputs.dll` from a release, or build it (below).
2. Put it in the runner's `mods` folder (for Vodka, `%LOCALAPPDATA%\larp\mods`). Create `mods` if needed.
3. Start the game through the runner as usual.

`LARP_SKIP_PLAYER_INPUTS=0` turns it off (1.0.0's `LARP_SKIP_PLAYER_ACCOUNT=0` still works). Deleting the DLL removes it.

## Supported build

Only retail `game_scarlett_master.exe` **1.0.2.1** (BLAKE3 `b99f876b74d4a77f…`). The mod checks every piece of the
game's code it uses before it changes anything; on any other build it does nothing and says so.

## What it does

No input is sent or made up. The mod hooks the main loop's once-a-frame call of the game update and, on the game's
main thread:

1. Waits until the start screen (the `boot_flow` state `0x45116851`) is up and its UI app is running (or, if that
   state cannot be read, until it has been up for 300 ms).
2. Hands the screen its own **PLAYER** event through the screen's event handler, as a press does. The screen sets
   its transition into the game. A screen that has only just started running can drop the event, so until the
   transition is set the mod hands it over again every 50 ms (it usually takes the third, about 140 ms in).
3. Gives player 1 the controller the game is waiting on. Until a button is held, the game keeps the pad pending; with
   nothing pressed it would later show "Controller Disconnected". The mod takes the pending pad and assigns it to
   player 1 with the game's own functions, the same ones a press leads to.

Then it stops; from then on the hook only forwards.

## Log

Each run writes `larp-skip-player-inputs.log` beside the DLL, for example:

```
larp-skip-player-inputs 1.0.1
[   10.69s] PLAYER handed to the start screen 0 ms after it was up (its app running); player 1's controller: assigned.
[   10.81s] the start screen took PLAYER 141 ms after the first one (3 handed over; transition 0x3ccaf19b, app state 2).
[   10.95s] SKIPPED: the start screen is gone 293 ms after the first PLAYER (3 handed over); pending controllers now Some(0).
```

## Build

```
cargo build --release
```

The DLL is `target\release\larp_skip_player_inputs.dll`. Windows, MSVC target, no dependencies.

## Credits

- The UI app manager, `GetAppState` and the start screen's state hash: ReVIctory (`apps/victory/src/boot_screen.rs`).
- The loader-notification setup and the near-allocation for the hook: [SavageCore/larp-exit-game](https://github.com/SavageCore/larp-exit-game).

## License

GPL-3.0-or-later. See `LICENSE`.

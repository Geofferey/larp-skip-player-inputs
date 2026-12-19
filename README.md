# Skip Player Inputs

A standalone native mod for LARP-based runners (Vodka, LarpCity and other forks) that removes the two presses GTA VI
waits for before it launches fully:

- **The start screen**: the blank screen with **ACCOUNT PICKER** and **PLAYER** in the corner, shown once the shaders
  are compiled. The game waits on it until a key, click or button is pressed.
- **"Controller Disconnected"**: the overlay that appears while the game loads when no controller has been given to
  player 1 ("Connect a controller to play the game"). The game keeps loading behind it but leaves it up until a key
  or button is held.

The game goes straight from the shader compile to loading your most recent save, with nothing pressed. Any keyboard,
mouse or controller works afterwards as usual.

## Install

1. Take `larp_skip_player_inputs.dll` from a release, or build it (below).
2. Put it in the runner's `mods` folder: for Vodka, the `mods` folder beside `vodka.exe`. Create `mods` if needed.
   Americas Launcher's Mods page can install it for you.
3. Start the game through the runner as usual.

`LARP_SKIP_PLAYER_INPUTS=0` turns it off. Deleting the DLL removes it.

## Supported build

Only retail `game_scarlett_master.exe` **1.0.2.1** (BLAKE3 `b99f876b74d4a77f…`). The mod checks every piece of the
game's code it uses before it changes anything; on any other build it does nothing and says so.

## How it works

The mod sends no input and creates no input event. It runs the game's own code that a press leads to, on the game's
main thread, from a hook on the main loop's once-a-frame call of the game update.

**The start screen.** The screen is a state of the game's `boot_flow` UI app (`0x45116851`) shown by a UI layer. A
press on it asks the layer to start the screen's transition into the game. The layer only starts a new transition
once the screen's own opening transition has finished. While the screen is up, the mod asks the layer the same
question the layer asks itself. On the first frame the answer is yes, it starts the transition into the game, once,
with the same call and the same entry from the screen's transition table that the layer uses after a press.

**Player 1's controller.** The game keeps each pad it sees in a pending list until a button is held on it, then gives
it to a player. If nothing is pressed, no player has a controller and the game shows "Controller Disconnected". On the
first frame a pad is pending once the start screen is leaving, the mod gives it to player 1, once, with the game's own
functions: the same copy, apply and assign steps a press leads to.

After that the mod is done, and the hook only forwards.

## Log

Each run writes `larp-skip-player-inputs.log` beside the DLL, for example:

```
larp-skip-player-inputs 1.0.1
[   10.98s] the start screen's transition into the game started 156 ms after it came up, on the first frame its layer takes it.
[   10.98s] player 1's controller assigned 0 ms after the transition started; pending now Some(0).
[   11.17s] SKIPPED: the start screen is gone 234 ms after its transition started.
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

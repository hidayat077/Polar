<p align="center"><img src="../android/images/logo.svg" alt="Polar logo" width="128"></p>

# Polar

Polar is a fork of [Banana Native](https://git.eden-emu.dev/Wick3dPhant0m/BananaNative), based on [nxnative](https://github.com/seedds/nxnative).

It runs Switch and Switch 2 games on Android phones from your own console dumps. Like Wine, it does not emulate hardware: the game's ARM64 code runs natively on the phone's CPU while Polar handles Horizon OS system services and translates NVN graphics to Vulkan (with ahead-of-time shader translation to SPIR-V).

> [!NOTE]
> Unofficial and experimental. This repository contains no Nintendo code, firmware, or keys, and does not decrypt anything. Use only dumps of games you own.

## Requirements

- Android 13+ phone with a Snapdragon (Adreno) GPU; Android 12/12L works with the experimental Android 12 build
- Your own game dump (`base/`, `updates/<version>/`, `dlc/`, or a `.nup` package)

## Setup

1. Install the Android APK (package name `dev.polar.android`) and grant **All files access**.
2. Prepare a game pack on Windows/Linux (`scripts/polar.bat` or `scripts/shader_rebuild_gui.py`) or directly on the phone via **Add game** → **Prepare**.
3. Launch the game from the app.

## Games

Currently supported games:

| Game | Version | Title ID |
| --- | --- | --- |
| [Alan Wake Remastered](../dm/games/0100623017A58000/README.md) | 1.0.1 | `0100623017A58000` |
| [Animal Crossing: New Horizons](../dm/games/01006F8002326000/README.md) | 3.0.3 | `01006F8002326000` |
| [BRAVELY DEFAULT Ⅱ](../dm/games/01006DC010326000/README.md) | 1.0.0 | `01006DC010326000` |
| [Bubsy 4D](../dm/games/0400F9E025342000/README.md) | 1.4.1 (Switch 2) | `0400F9E025342000` |
| [DARK SOULS: REMASTERED](../dm/games/01004AB00A260000/README.md) | 1.0.3 | `01004AB00A260000` |
| [Divinity: Original Sin 2 - Definitive Edition](../dm/games/010027400CDC6000/README.md) | 1.0.12 | `010027400CDC6000` |
| [Donkey Kong Bananza](../dm/games/040074A01BF12000/README.md) | v458752 (Switch 2) | `040074A01BF12000` |
| [DRAGON BALL: Sparking! ZERO](../dm/games/010035F022078000/README.md) | 2.0.76 | `010035F022078000` |
| [DRAGON QUEST MONSTERS: The Withered World](../dm/games/01000F1021FB0000/README.md) | 1.0.1 | `01000F1021FB0000` |
| [DRAGON QUEST XI S: Echoes of an Elusive Age – Definitive Edition](../dm/games/01006C300E9F0000/README.md) | 1.0.4 | `01006C300E9F0000` |
| [Dying Light: Platinum Edition](../dm/games/01008C8012920000/README.md) | 1.0.5 | `01008C8012920000` |
| [Fast Fusion](../dm/games/040041E0212AE000/README.md) | v262144 (Switch 2) | `040041E0212AE000` |
| [FINAL FANTASY RESONANCE](../dm/games/0100606026F12000/README.md) | 1.0.1 | `0100606026F12000` |
| [GOD EATER 3](../dm/games/01001C700873E000/README.md) | 2.5.1 | `01001C700873E000` |
| [Guilty Gear Strive](../dm/games/0100AB401F136000/README.md) | 1.08 | `0100AB401F136000` |
| [Hellblade: Senua's Sacrifice](../dm/games/010044500CF8E000/README.md) | 1.1.0 | `010044500CF8E000` |
| [Hogwarts Legacy](../dm/games/0100F7E00C70E000/README.md) | 1.0.5 | `0100F7E00C70E000` |
| [It Takes Two](../dm/games/010092A0172E4000/README.md) | 1.0.5 | `010092A0172E4000` |
| [LEGO Horizon Adventures](../dm/games/010073C01AF34000/README.md) | 1.4.0 | `010073C01AF34000` |
| [LEGO Jurassic World](../dm/games/01001C100E772000/README.md) | 1.0.1 | `01001C100E772000` |
| [LEGO Star Wars: The Skywalker Saga](../dm/games/010042D00D900000/README.md) | 1.10.0 | `010042D00D900000` |
| [Little Nightmares II](../dm/games/010097100EDD6000/README.md) | 1.4 | `010097100EDD6000` |
| [Little Nightmares III](../dm/games/010066101A55A000/README.md) | 1.2.1 | `010066101A55A000` |
| [Live A Live](../dm/games/0100CF801776C000/README.md) | 1.0.1 | `0100CF801776C000` |
| [Luigi's Mansion 2 HD](../dm/games/010048701995E000/README.md) | 1.0.0 | `010048701995E000` |
| [Luigi's Mansion 3](../dm/games/0100DCA0064A6000/README.md) | 1.4.0 | `0100DCA0064A6000` |
| [Mario Kart 8 Deluxe](../dm/games/0100152000022000/README.md) | 4.0.1 | `0100152000022000` |
| [Mewgenics](../dm/games/04009B802881A000/README.md) | 1.1.21220 (Switch 2)| `04009B802881A000` |
| [Minecraft Dungeons II](../dm/games/0100A7C01B792000/README.md) | 1.1.3.0 | `0100A7C01B792000` |
| [MOUSE P.I. For Hire](../dm/games/040094B02455C000/README.md) | v458752 (Switch 2) | `040094B02455C000` |
| [Need for Speed: Hot Pursuit Remastered](../dm/games/010029B0118E8000/README.md) | 1.0.3 | `010029B0118E8000` |
| [Ni no Kuni Wrath of the White Witch](../dm/games/0100E5600D446000/README.md) | 1.0.2 | `0100E5600D446000` |
| [NieR:Automata The End of YoRHa Edition, Asian release](../dm/games/0100B8E016F76000/README.md) | 1.0.3 | `0100B8E016F76000` |
| [Nine Sols](../dm/games/0100D810170D0000/README.md) | 1.5 | `0100D810170D0000` |
| [No Man's Sky](../dm/games/0100853015E86000/README.md) | v5308416 (7.10.0) | `0100853015E86000` |
| [Octopath Traveler 0](../dm/games/01005270232F2000/README.md) | 1.0.5 | `01005270232F2000` |
| [Outlast 2](../dm/games/0100DE70085E8000/README.md) | 1.0.0 | `0100DE70085E8000` |
| [Outlast: Bundle of Terror](../dm/games/01008D4007A1E000/README.md) | 1.0.1 | `01008D4007A1E000` |
| [Persona 3 Reload](../dm/games/040091C0232EE000/README.md) | v262144 (Switch 2) | `040091C0232EE000` |
| [Persona 4 Golden](../dm/games/010062B01525C000/README.md) | 1.0.2 | `010062B01525C000` |
| [Pokémon Legends: Arceus](../dm/games/01001F5010DFA000/README.md) | 1.1.1 | `01001F5010DFA000` |
| [Pokémon Legends: Z-A](../dm/games/0100F43008C44000/README.md) | 2.0.2 | `0100F43008C44000` |
| [Pokémon Pokopia](../dm/games/0400A3A01EE4C000/README.md) | 3.0.0 (Switch 2) | `0400A3A01EE4C000` |
| [Pokémon Scarlet](../dm/games/0100A3D008C5C000/README.md) | 4.0.0 | `0100A3D008C5C000` |
| [Pokémon Violet](../dm/games/01008F6008C5E000/README.md) | 1.0.0 | `01008F6008C5E000` |
| [Rayman Legends: Definitive Edition](../dm/games/01005FF002E2A000/README.md) | 1.2 | `01005FF002E2A000` |
| [Sid Meier's Civilization VII](../dm/games/0100C3601518C000/README.md) | 1.5.1 | `0100C3601518C000` |
| [Silver Pines](../dm/games/0100D5B026844000/README.md) | 1.0.2 | `0100D5B026844000` |
| [South Park: The Fractured but Whole](../dm/games/01008F2005154000/README.md) | 1.0.5 | `01008F2005154000` |
| [Subnautica: Below Zero](../dm/games/010014C011146000/README.md) | 1.23.55063 | `010014C011146000` |
| [Super Mario Bros. Wonder](../dm/games/010015100B514000/README.md) | 1.2.1 | `010015100B514000` |
| [Super Mario Galaxy](../dm/games/010099C022B96000/README.md) | 1.3.1 | `010099C022B96000` |
| [Super Mario Galaxy 2](../dm/games/0100FD8022DAA000/README.md) | 1.4.0 | `0100FD8022DAA000` |
| [Super Mario Odyssey](../dm/games/0100000000010000/README.md) | 1.4.1 | `0100000000010000` |
| [Super Meat Boy 3D](../dm/games/040062C02722A000/README.md) | 1.0.0.10 (Switch 2) | `040062C02722A000` |
| [The Adventures of Elliot: The Millennium Tales](../dm/games/0400B6302227E000/README.md) | v196608 (Switch 2) | `0400B6302227E000` |
| [The Elder Scrolls V: Skyrim](../dm/games/01000A10041EA000/README.md) | 1.1.404 | `01000A10041EA000` |
| [The Invincible](../dm/games/01001C70249B8000/README.md) | 1.0.0 | `01001C70249B8000` |
| [The Legend of Zelda: Breath of the Wild](../dm/games/01007EF00011E000/README.md) | 1.9.0 | `01007EF00011E000` |
| [The Legend of Zelda: Echoes of Wisdom](../dm/games/01008CF01BAAC000/README.md) | 1.1.0 | `01008CF01BAAC000` |
| [The Legend of Zelda: Link's Awakening](../dm/games/01006BB00C6F0000/README.md) | 1.1.0 | `01006BB00C6F0000` |
| [The Legend of Zelda: Tears of the Kingdom](../dm/games/0100F2C0115B6000/README.md) | 1.4.3 | `0100F2C0115B6000` |
| [The Plucky Squire](../dm/games/01006BD018B54000/README.md) | 1.0.8 | `01006BD018B54000` |
| [Trails in the Sky 1st Chapter](../dm/games/01002C9022770000/README.md) | 1.0.8 | `01002C9022770000` |
| [Trails in the Sky 2nd Chapter](../dm/games/01007A2027548000/README.md) | 1.0.5 | `01007A2027548000` |
| [TRIANGLE STRATEGY](../dm/games/0100CC80140F8000/README.md) | 1.1.1 | `0100CC80140F8000` |
| [Troublemaker](../dm/games/01001040220E8000/README.md) | 1.0.2 | `01001040220E8000` |
| [TRUXTON EXTREME](../dm/games/0400E5502720C000/README.md) | 1.0.3 (Switch 2) | `0400E5502720C000` |
| [Unravel Two](../dm/games/0100E5D00CC0C000/README.md) | 1.0.1 | `0100E5D00CC0C000` |
| [What Remains of Edith Finch](../dm/games/010038900DFE0000/README.md) | 1.0.0 | `010038900DFE0000` |
| [The Witcher 3: Wild Hunt](../dm/games/0100E67012924000/README.md) | 4.04b | `0100E67012924000` |
| [Xenoblade Chronicles 2](../dm/games/0100E95004038000/README.md) | 3.0.1 | `0100E95004038000` |
| [Ys IX: Monstrum Nox](../dm/games/0100E390124D8000/README.md) | 1.0.3 | `0100E390124D8000` |
| [Ys X: Nordics](../dm/games/0100BAC01E57E000/README.md) | 1.0.3 | `0100BAC01E57E000` |



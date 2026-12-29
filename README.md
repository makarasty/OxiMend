<h1>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/hero.dark.svg">
  <img alt="OxiMend. Finds what is wrong with your Windows PC. Asks before it repairs." src="docs/readme/hero.light.svg" width="838">
</picture>
</h1>

Tell OxiMend what is wrong with your PC, in your own words. It looks at the machine, says what it found and how it knows, and repairs only what you agree to.

No account, no telemetry, and it works offline. In English and Russian.

[![ci](https://github.com/makarasty/OxiMend/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/makarasty/OxiMend/actions/workflows/ci.yml?query=branch%3Amain)
[![compat](https://github.com/makarasty/OxiMend/actions/workflows/compat.yml/badge.svg?branch=main)](https://github.com/makarasty/OxiMend/actions/workflows/compat.yml?query=branch%3Amain)
[![release](https://img.shields.io/github/v/release/makarasty/OxiMend?include_prereleases&label=release)](https://github.com/makarasty/OxiMend/releases)

[Get it](#get-it) · [What it repairs](#what-it-repairs) · [Privacy](#privacy) · [Language model](#the-language-model) · [Build it](#build-it)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/slow.dark.webp">
  <img alt="Somebody types: the computer has become very slow. Five checks run one after another, free space on the drive is marked, and a card with four steps to free up space appears." src="docs/readme/slow.light.webp" width="838">
</picture>

Five checks, one cause, four steps. Nothing was changed to find that out.

## When the internet is gone

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/proxy.dark.webp">
  <img alt="The way to the internet breaks at the last step: sites do not open. A sheet shows that the proxy server would go from on to off. After a click the four steps are checked again, sites open, and the list of changes offers to undo it." src="docs/readme/proxy.light.webp" width="838">
</picture>

A VPN was removed, and its proxy setting stayed behind. OxiMend finds it, shows what would change, turns it off after your click, checks the sites again, and keeps an Undo button.

## How a repair goes

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/flow.dark.svg">
  <img alt="Looks: reads, changes nothing. Explains: the cause, and how it knows. Asks: shows what would change. Repairs: only what you agreed to. Checks: runs the same test again. Can undo: 5 of its 8 repairs." src="docs/readme/flow.light.svg" width="838">
</picture>

If a repair in your own settings did not help, the old setting comes back by itself. For a setting of the whole system OxiMend asks first.

## What it repairs

Eight things, all about the internet. The list is built into the program, and nothing outside it can be changed.

| Repair | Undo |
| :--- | :--- |
| Turn off a dead proxy server | Yes |
| Turn off a proxy script | Yes |
| Turn off the proxy of Windows services | Yes |
| Turn off a line of the hosts file that sends a site to a wrong address | Yes |
| Take the DNS servers from the network again | Yes |
| Clear the saved addresses of sites | No |
| Restart the network adapter | No |
| Reset the network settings of Windows (Winsock) | No |

This is what you see before any of them:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/consent.dark.webp">
  <img alt="The sheet before a change. A label says: can be undone. Proxy server, on to off, the address stays saved. A few seconds. Then OxiMend checks the sites again. Two buttons: turn off the proxy, leave it as it is." src="docs/readme/consent.light.webp" width="838">
</picture>

A repair of the whole system also needs the permission of Windows, and then a second yes in a window of its own. On a PC that a company manages, or with a proxy, VPN or DNS that looks set on purpose, OxiMend explains and asks first.

## What it explains

For everything else it makes its checks and gives you written steps to follow. There are 20 such guides:

| What is wrong | Steps for |
| :--- | :--- |
| Slow or hot | Room on the drive, memory, programs at the start, cooling, power mode |
| A part is failing | Saving your files first, testing the memory, taking it to a service |
| Something does not work | Sound, a device, the graphics driver, a program that crashes, malware, a lost password |
| No network | Cable and Wi-Fi, router, provider, sign-in page, a wrong clock, whom to ask at work |

A drive that is failing comes before all other advice.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/main.dark.webp">
  <img alt="The main page. A field for the question, the way to the internet in four steps, and tiles for memory, system drive, processor, graphics card and power mode." src="docs/readme/main.light.webp" width="838">
</picture>

## What it never does

- Clean the registry, promise more FPS, or remove parts of Windows
- Turn off Defender, the firewall or updates
- Install a kernel driver
- Run a command that a model or a web page has written
- Show a health score or a count of "problems found"

## Privacy

No account, no telemetry, no crash reports. Your question is answered on your PC.

What does go out:

- For the check of the internet: a ping to your router, a lookup of `www.microsoft.com` at your DNS servers and at `1.1.1.1`, and a request for the headers of `learn.microsoft.com` and `cp.cloudflare.com`. [The full list](docs/PROBES.md#what-leaves-the-pc).
- If you press the button that downloads the language model: one file from Hugging Face, at a fixed address, compared with a known SHA-256.

## The language model

Optional. OxiMend answers clear questions with plain code. The model helps when a question is not clear: it picks the next check or one of the answers above. It cannot write a command, and what it says is marked.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/model.dark.webp">
  <img alt="An answer about headphones without sound. A box says: what the language model thinks, it can be wrong. Below it are four steps." src="docs/readme/model.light.webp" width="838">
</picture>

It is Qwen3.5 4B, in one of two sizes:

| | PC with 8 GB of memory | 12 GB and more |
| :--- | :--- | :--- |
| Download | 2.29 GB | 2.74 GB |
| Free memory it needs | 3.5 GB | 4 GB |
| Right first step, of 80 test questions | 56 to 57 | 60 to 61 |

Without a model OxiMend gets 37 of the 80 right. The questions were written for the test, so real ones may go differently. The window counts gigabytes as Explorer does, so it says 2.6 for the larger file.

What we know to be weak:

- Things no check can see, such as sound, a printer or a password. There the model picked the right steps in 17 cases of 40.
- Speed on a small machine. With two cores and no graphics card, the first answer took 134 seconds and the next one 76.

A graphics card makes it quick, once the card has proven itself: OxiMend gives it and the processor the same question and keeps the card only if the answer is the same and clearly faster. With an NVIDIA card with 12 GB and an eight-core desktop processor, the engine started by hand, a question took 7.9 seconds on the processor and 1.0 on the card. The very first one took the card 8.7, because its driver builds its programs then. That is the one real card tried so far.

How this was measured: [decisions D12](docs/DECISIONS.md#d12-the-model-is-chosen-by-our-own-test) and [D13](docs/DECISIONS.md#d13-a-gpu-has-to-prove-itself-with-a-long-prompt), and [the window](docs/WINDOW.md#the-question).

## Get it

You need 64-bit Windows 10 or 11.

1. Take `OxiMend-v0.1.0-windows-x64.zip` (26 MB) from the [releases page](https://github.com/makarasty/OxiMend/releases).
2. Unpack all of it and open `OxiMend.exe`.

The files are not signed yet, so Windows SmartScreen will warn you. There is no installer.

**Where it stands:** early. The network repairs, the questions and the model work and are tested. An installer, a signature and updates are [still to come](docs/ROADMAP.md). Windows 10 is not in the tests yet. No licence has been chosen so far.

## Build it

You need [Rust](https://rustup.rs) and the C++ build tools of Visual Studio, on Windows.

```sh
cargo build --locked --release
```

`OxiMend.exe` and `OxiMendWorker.exe` are then in `target/release` and belong side by side. The engine of the model is built [by a recipe of its own](.github/actions/engine/action.yml). Without its folder `engine` beside the program everything works but the model.

The program is written in Rust with a [Slint](https://slint.dev) window. On a GitHub runner with Windows Server 2025 it took 173 ms to the first painted window and 7.3 MB of memory ([table](docs/WINDOW.md#what-it-costs)).

## How it is tested

The tests break a real Windows and let OxiMend repair it.

- A push that changes code runs the rules on Linux and all Windows tests on Windows Server 2025. Then a script opens the release build, finds a dead proxy through the window, agrees, sees sites open, and undoes it.
- A change of main also runs on Windows 11 and Windows Server 2022, with longer walks: keyboard only, two windows at once, closed in the middle of a change, no network at all. The Windows 11 machine has an arm processor and runs the x64 files in emulation.
- When the code of the model changes, a runner downloads the real one through the window and asks it.

What these machines cannot show, such as Wi-Fi, a battery or a SATA drive, is [written down](docs/PROBES.md#what-the-runner-could-not-show).

## Read more

- [Spec](docs/SPEC.md): what it does and refuses to do
- [Architecture](docs/ARCHITECTURE.md): processes, rights, undo
- [Decisions](docs/DECISIONS.md): why it is built this way, with the arguments against
- [Roadmap](docs/ROADMAP.md): what comes next
- [Working rules](AGENTS.md): for whoever changes the code

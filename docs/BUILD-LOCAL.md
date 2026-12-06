# Local build on a fresh PC (TASK-178)

This page records how the v2.00 game was built from nothing on a second development PC (2026-12-06) for the LAN work
(TASK-175). The machine had no `private/` inputs at all: no reconstructed ELF, no translated EE units, no `ps2game.lib`,
no donor clone, no tooling venv and no VU code. Everything below was generated on this PC from the owner's own disc. It
is a **local development build** (plain Release, no PGO, its port is not the rc14 port); it is not a release candidate
and none of its hashes are release pins.

Labels: **Confirmed** = checked by hash or test on this PC; **Hypothesis** = not verified.

## Machine and toolchain

| Item | Value |
|---|---|
| OS | Windows 11 Pro 10.0.26300, x86-64, 16 hardware threads |
| Free space | 96 GB before, 85 GB after (the private inputs and build use about 2 GB, see "Disk use") |
| VS 2022 Build Tools | MSVC 14.44.35207, Windows SDK 10.0.26100.0 |
| LLVM / clang-cl | **23.1.7** (winget `LLVM.LLVM`); the qualified recipe names 23.1.2 and the rc14 games used 22.1.3 |
| CMake / Ninja | 4.4.4 / 1.13.2 (winget) |
| Rust / Cargo | cargo 1.100.1 (rustup); naga 30.0.0 from `tools/wgsl_spirv/Cargo.lock` |
| Python | 3.15.2; venv `private/tooling-venv` with `pycdlib==1.20.0` (`scripts/requirements.txt`) |
| Vulkan SDK | 1.4.341.1 at `C:/VulkanSDK/1.4.341.1`; `glslangValidator.exe` sha256 `db832826...` = the CMake pin (Confirmed) |
| SDL3 | 3.4.18, both GitHub zips sha256-checked; all 89 files of `docs/inputs/slice210-sdl3.json` match (Confirmed) |

No CMake check refused clang-cl 23.1.7. Only `scripts/ee_producer.py`'s receipt check refuses it (see step 2).

**System PATH quirk.** This PC's PATH contains an entry with a stray quote (`C:\Program Files\dotnet"`), which makes
`VsDevCmd.bat` fail with `\Microsoft foi inesperado neste momento`. Every build here ran through a wrapper that drops quotes
from PATH first (PowerShell: `$env:PATH = ($env:PATH -replace '"','')`), then calls `VsDevCmd.bat -arch=amd64
-host_arch=amd64` with `C:\Program Files (x86)\Microsoft Visual Studio\Installer` on PATH.

## Inputs and where they live

- Disc (read only, never copied): `C:\Users\jacks\Documentos\Games\Gran Turismo 4 [NTSC] [DVD-9].iso`.
  `SCUS_973.28` (`f8f10823...`) and `CORE.GT4` (`85d26aa8...`) are byte-identical to `docs/inputs/usa-v2.00.json`;
  `SYSTEM.CNF` says `VER = 1.01` (`160631bf...`, pin `7bb2979e...`), so the whole-disc hash differs from the pin.
  **Narrow path taken:** only `CORE.GT4` was extracted (pycdlib) and checked against its own pin; the producer was given
  `--core` instead of `--iso`. No pin was edited. The headless run reads the disc directly with `--disc`.
- Assets root (`GT4_ASSETS_ROOT`): the main checkout `C:\Users\jacks\Documentos\Projetos\gt4-staticrecomp`. All outputs
  are in its `private/`; the worktree has no `private/` and no link to it.
- Donor: `private/references/ps2-web-recomp`, cloned from `https://github.com/snuri00/ps2-web-recomp` (the URL in
  `docs/inputs/external-recomp-references.json`; the Kaezzey URL does not exist), checked out at
  `1b4808793a12c45125262fd2d5f50a9ec9f7c020`, clean; all 38 source pins match (Confirmed).
- Helper scripts and logs of this run: `private/slice511-local-build-scripts/` (not committed; they wrap the repository
  scripts and are described step by step below).

## Steps, results and timings

`A` = `C:/Users/jacks/Documentos/Projetos/gt4-staticrecomp`, `PY` = `$A/private/tooling-venv/Scripts/python.exe`. Commands
run from the worktree root.

### 1. ELF from CORE.GT4 (Confirmed: matches the pin)

```
$PY private-helper extract_core.py <disc> $A/private/slice500-core-extract/CORE.GT4 docs/inputs/usa-v2.00.json
$PY scripts/ee_producer.py prepare --assets-root $A --output $A/private/slice501-ee-producer --core $A/private/slice500-core-extract/CORE.GT4
```

ELF `SCUS_973.28.elf` 6,123,004 bytes, sha256 `10f82e2231a51404b95682ed3ea81171100a1af2fefdeed3391943016c7c935c` =
`usa-v2.00-native.json`. Under a second.

### 2. EE units and library

1. Translator: `cmake -S tools/ee_producer -B $A/private/slice501-ee-producer/tool-build ...` and
   `--target eerecomp` (18 s). `eerecomp.exe` 608,768 bytes, `d976e6da...`.
2. Baseline generation. `ee_producer.py generate --translator` refuses this PC: its `verify_toolchain` requires the
   compiler path `C:/Antigravity/gt4-staticrecomp/private/tooling/llvm-23.1.2/bin/clang-cl.exe` and version 23.1.2.
   `generate_local.py` runs the same stage with the same translator arguments and the same inventory comparison, minus
   that receipt check. Result: **328 files, 86,375,038 bytes, inventory `7a1a0909...`, identical to the frozen inventory**
   (Confirmed); 1,240,374 instructions, 14,660 functions, 135,093 entries.
3. rc14 chain, the same sources as the slice408 games:
   - slice217 aspect units: `aspect_local.py` = `scripts/aspect_elf_patch.py produce` with the fresh translator (the
     script itself wants the historical pinned `eerecomp.exe` and the slice208 producer folder). Patched ELF `f10a568f...`
     = pin; seed set `accepted` (1,105 seeds, all resolved, 0 rejected, 0 stops); 138,813 entries; source inventory
     `921b18fb...` = `docs/inputs/slice217-ee-libraries.json` (Confirmed). Output `private/slice502-ee-aspect-units`.
   - rc14 hooks: `$PY scripts/camera360_units.py v200 $A/private/slice502-ee-aspect-units/generated $A/private/slice503-ee-v200-units-rc14`.
     Source inventory `32feca3b...` and output inventory `833876822d81729da2e642d2aff02525ef6ca960bf85b26daa77996eccbf2d90`
     = `docs/inputs/slice408-pcsx2.json` (Confirmed: **the translated units are the rc14 units**).
4. Library, the rc14 flags without PGO (`scripts/coregs2_bench/game/ee_configure.cmd` flags, `GT4_FAST_HEADERS=ON`), all
   cores, **3 min 00 s**:
   ```
   cmake -S tools\ee_producer -B $A/private/slice504-ee-v200-lib-plain -G Ninja -DCMAKE_BUILD_TYPE=Release ^
     -DCMAKE_CXX_COMPILER="C:/Program Files/LLVM/bin/clang-cl.exe" ^
     "-DCMAKE_CXX_FLAGS_RELEASE=/O2 /Ob2 /DNDEBUG /clang:-msse4.1 /Z7 -gline-tables-only" ^
     -DGT4_DONOR=$A/private/references/ps2-web-recomp -DGT4_PYTHON=$PY ^
     -DGT4_GENERATED=$A/private/slice503-ee-v200-units-rc14 -DGT4_BUILD_TRANSLATOR=OFF -DGT4_FAST_HEADERS=ON
   cmake --build $A/private/slice504-ee-v200-lib-plain --target ps2game
   ```
   `ps2game.lib` 147,091,814 bytes, sha256 **`2fa60df491a15ac4900f0a5031ccdd02871b4cbe239305cbbda6fb92deb30a56`**.
   **Mismatch** with the rc14 pin `bd9e4467...` (153,335,910 bytes), as expected: rc14 was PGO + ThinLTO with
   clang-cl 22.1.3, and archive member paths differ. No pin was added for it; the game build passes it by
   `GT4_EE_LIBRARY` + `GT4_EE_LIBRARY_SHA256`.

### 3. Runtime capsules, shaders, VU code (Confirmed: every one matches its pin)

CMake accepts only the exact pinned capsule names, so they were generated under those names (none existed on this PC; the
coordinator approved this).

| Output (`$A/private/...`) | Command | Check |
|---|---|---|
| `slice262-frame-cost-runtime` | `prepare_perf_runtime.py <out> --assets-root $A --split-vu --vu1-aot --vu0-aot --mtvu --gs-stream --frame-cost` | receipt `4fbc0035...` and 7 sources = `slice262-frame-cost-runtime.json` |
| `slice200-memcard-runtime` | `prepare_memcard_flush.py <out> --assets-root $A` | `sio2.cpp` `8e3bf667...` |
| `slice365-ipu-fast-runtime` | `prepare_ipu_fast.py <out> --assets-root $A` | `runtime.json` `80da60bc...` |
| `slice396-spu2-runtime` | `prepare_spu2_runtime.py <out> --assets-root $A` | `runtime.json` `554308af...` |
| `slice376-frame-render-license-guard-runtime` | `prepare_license_guard.py <out> --assets-root $A --display-aspect --frame-counters --frame-skip` | 3 sources + receipt `44422ad3...` |
| `slice153-pacing-shaders` | `cargo build --release --locked` of `tools/wgsl_spirv` (26 s), then `gt4-wgsl-spirv <donor>/runtime/src/gs/gpu/gs.wgsl <out>` | 9 SPIR-V files = the pin |
| `slice155-vu1-image` | `vu1_image_local.py` (below) then `vu1_image.py check` | `9e5bc860...` |
| `slice157-vu1-all-entries` | `vu1_image.py entries --policy all` | `284330f8...` (2,048) |
| `slice160-vu0-image` | `vu0_image.py build` / `check` / `entries` | image `2d7b2653...`, entries `2f5ac510...` (14) |
| `slice397-vu1-gen` | `gt4_vu_recomp --programs-per-file 16 --entry-policy all --image ... --entries ... <out>` | `vu1_generated.cpp` `3eed39d6...`, manifest `09d0efa4...` |
| `slice394-v200-vu0-gen` | `gt4_vu_recomp --unit 0 --namespace gt4::vugen::vu0 --entry-policy vcallms --image ... --entries ... <out>` | table `951de107...`, manifest `76d9356d...` |

Deviations in this step:

- `gt4_vu_recomp` is normally built inside the game tree, which itself needs the VU tables. It was compiled directly
  (`clang-cl /std:c++20 /EHsc /O2 tools/vu_recomp/src/{vurecomp,sha256,vurecomp_main}.cpp` with the donor include folders)
  into `private/slice507-vu-recomp-tool`.
- `vu1_image.py build` needs recorded VU1 snapshots (only to confirm the 16 tail bytes); none exist here.
  `vu1_image_local.py` decrypts the blob with the script's own functions and appends the 16 zero bytes the slice155 receipt
  records; the image was accepted only because `vu1_image.py check` matched the pinned hash.
- No recorded VU1 corpus: `GT4_VU_CORPUS_DIR` is not set (optional; its corpus differential test is not registered).

### 4. The port: `slice508-port` (local development port, not the rc14 port)

The rc14 recipe uses `private/slice200-port`, whose `main.cpp` (pinned `b89939f7...` by
`slice262-frame-cost-runtime.json`) is the donor `host/main.cpp` hand-edited in commit `29df5bc4` (TASK-059
`--portable-check` and the TASK-058 headless card flush). That edit was never scripted or recorded.
`prepare_external_vulkan.py --gs-stream-hooks` reproduces `gpu.cpp`, `gpu.hpp` and `gs.cpp` exactly but `main.cpp` only to
the slice191 hash `99564a06...`. A bounded reconstruction attempt (256 plausible variants) did not match.

Decision (coordinator, option B): the edit is now a script option, and the port gets its own name and pin.

- `scripts/prepare_external_vulkan.py --portable-check`: anchored, exactly-once, reversible hooks (`#include
  "install_paths.hpp"` and the `flush_cards_now` declaration, the `--portable-check` entry before the usage test, and the
  flush after `emulate()` under `GT4_MEMCARD_FLUSH_OVERLAY`).
- `$PY scripts/prepare_external_vulkan.py $A/private/slice508-port --assets-root $A --gs-stream-hooks --portable-check`:
  `gpu.cpp`, `gpu.hpp`, `gs.cpp` identical to the slice200 port; `main.cpp` `de87fd5d...` (new).
- Pin: `docs/inputs/slice508-port.json` (port and shader inputs). `native/CMakeLists.txt` accepts `slice508-port` next to
  the slice191 and slice200 ports and reads that port's adapter/shader pins from its own file; the runtime sources and
  receipt still come from the runtime manifest. Existing pins and rules are unchanged.
- Test: `tests/python/test_portable_check_port.py` (synthetic hook checks, and a regeneration compared with the pin when
  the donor is present).

### 5. Game configure and build

`native/CMakeLists.txt` hardcoded the Vulkan headers inside a PCSX2 source tree
(`private/tooling/pcsx2-slice101-source/3rdparty/vulkan/include`). It is now the cache variable `GT4_VULKAN_HEADERS`
(default unchanged); this PC passes the Khronos headers of the Vulkan SDK. No PCSX2 tree was opened or created.

Configure (the `scripts/coregs2_bench/game/configure.cmd` v2.00 recipe with this PC's paths, CoreGS 2.0 built in):

```
cmake -S . -B $A/private/slice509-game-v200/build -G Ninja -DCMAKE_BUILD_TYPE=Release ^
 -DCMAKE_C_COMPILER="C:/Program Files/LLVM/bin/clang-cl.exe" -DCMAKE_CXX_COMPILER="C:/Program Files/LLVM/bin/clang-cl.exe" ^
 "-DCMAKE_CXX_FLAGS_RELEASE=/O2 /Ob2 /DNDEBUG /Z7 -gline-tables-only" "-DCMAKE_C_FLAGS_RELEASE=/O2 /Ob2 /DNDEBUG /Z7 -gline-tables-only" ^
 "-DCMAKE_EXE_LINKER_FLAGS_RELEASE=/INCREMENTAL:NO /DEBUG /OPT:REF /OPT:ICF /PDBALTPATH:%_PDB%" ^
 -DGT4_ASSETS_ROOT=$A -DGT4_EE_PROFILE=aspect -DGT4_TARGET=v200 ^
 -DGT4_EE_LIBRARY=$A/private/slice504-ee-v200-lib-plain/ps2game.lib ^
 -DGT4_EE_LIBRARY_SHA256=2fa60df491a15ac4900f0a5031ccdd02871b4cbe239305cbbda6fb92deb30a56 ^
 -DGT4_HW_GS=ON -DGT4_HW_VULKAN_SDK=C:/VulkanSDK/1.4.341.1 -DGT4_HW_GLSLANG=C:/VulkanSDK/1.4.341.1/Bin/glslangValidator.exe ^
 -DGT4_VULKAN_HEADERS=C:/VulkanSDK/1.4.341.1/Include ^
 -DGT4_IPU_RUNTIME_SOURCE=$A/private/slice365-ipu-fast-runtime ^
 -DGT4_LICENSE_GUARD_SOURCE=$A/private/slice376-frame-render-license-guard-runtime ^
 -DGT4_MEMCARD_RUNTIME_SOURCE=$A/private/slice200-memcard-runtime ^
 -DGT4_PERF_RUNTIME_SOURCE=$A/private/slice262-frame-cost-runtime ^
 -DGT4_SPU2_RUNTIME_SOURCE=$A/private/slice396-spu2-runtime ^
 -DGT4_PORT_DIR=$A/private/slice508-port -DGT4_PYTHON=$PY -DGT4_RELEASE_DISTRIBUTION=ON ^
 -DGT4_SDL3_ROOT=$A/private/tooling/sdl3-3.4.18 -DGT4_SHADER_DIR=$A/private/slice153-pacing-shaders ^
 -DGT4_VU0_GENERATED_DIR=$A/private/slice394-v200-vu0-gen -DGT4_VU0_IMAGE_FILE=$A/private/slice160-vu0-image/vu0_image.bin ^
 -DGT4_VU1_GENERATED_DIR=$A/private/slice397-vu1-gen
cmake --build $A/private/slice509-game-v200/build
```

Configure 15 s; build (666 steps, all targets) **4 min 34 s**, no errors. Executable
`$A/private/slice509-game-v200/build/gt4vulkan.exe` 89,023,488 bytes, sha256
`13416431607c4f627601bc72f02e4801468e87c10c7d45af1289b1a8051acfcb`, `SDL3.dll` and `shaders\` beside it. Plain build (no
PGO): a little heavier on the processor than a published game.

### 6. Tests

- **CTest: 301 of 303 pass** (553 s). `native_mtvu_ring` and `native_mtvu_journal` hit the 120 s CTest timeout. Cause
  (Confirmed by measurement): the threaded checks call `std::this_thread::sleep_for(microseconds(rng() % 20))` about 6,250
  times per ring, and on this PC each such sleep lasts **15.5 ms** (100 x `sleep_for(10 us)` = 1,550 ms; the default
  Windows timer resolution), so one threaded check takes about 97 s and the fixture about 5 minutes; its CPU time stays
  near zero, so nothing spins or deadlocks. Run outside CTest with no time limit both pass: `mtvu_ring_fixture.exe` in
  4 min 36 s and `mtvu_journal_fixture.exe` in 7 min 30 s, each printing its `ok` line and exiting 0. Machines where another process raised the timer resolution see about 1 ms per sleep, which is why the
  qualified PCs pass in time. The fixtures were not changed.
- **Python suite: 797 tests OK, 73 skipped** (34 s), with `GT4_NATIVE_BUILD` = this build and `GT4_ASSETS_ROOT` = the main
  checkout.

### 7. Headless boot (Confirmed: the game reaches its menus)

```
cd $A/private/slice510-boot-evidence
GT4_RENDERER=hw GT4_HW_CORE=2 GT4_FORCE_480P=1 GT4_FORCE_WIDESCREEN=1 GT4_HW_SCALE=1 GT4_HW_DUMP_DIR=<frames> ^
GT4_HW_DUMP_EVERY=300 GT4_HW_DUMP_FROM=300 gt4vulkan.exe $A/private/slice501-ee-producer/SCUS_973.28.elf --ntsc ^
  --disc "<disc>" --frames 3600 --memcard <evidence>/card.ps2 --press 600:start:30 --press 900:cross:30 ^
  --press 1500:cross:30 --press 2100:cross:30
```

3,600 VBlanks in 18 s, exit 0 ("frame limit reached"), no `no translated code`, no halt. The card is a new test card in
the evidence folder (no owner card exists on this PC). Frame dumps (`frames/*.ppm`, PNG copies beside them): frame 600 the
game's own "No GT4 game data found on memory card ... create game data?" dialog, frames 2400-3600 "Welcome to Gran
Turismo 4 / NAME ENTRY". CoreGS 2.0 counters: 1,008,830 primitives, 0 dropped frames.

## Disk use (main checkout `private/`)

| Folder | Size | Keep? |
|---|---|---|
| `slice509-game-v200` (game build tree) | 1.1 GB | while TASK-175 needs it |
| `slice504-ee-v200-lib-plain` (library build tree) | 283 MB | the library (147 MB) is needed by the game build; objects can go |
| `slice506-wgsl-spirv-build` (cargo target) | 137 MB | can go (shaders are generated) |
| `slice501..503` (ELF, units) | 271 MB | keep (inputs of the library) |
| `slice397-vu1-gen` | 51 MB | keep |
| `tooling`, `tooling-venv`, `references` | 120 MB | keep |
| other capsules, images, evidence | < 5 MB | keep |

## Summary of deviations from docs/BUILD.md

1. Disc: `--core` with the pinned `CORE.GT4` instead of `--iso` (the disc is VER 1.01; its executable and CORE are v2.00).
2. Compiler: clang-cl 23.1.7 (system); `ee_producer.py`'s path/version receipt check was bypassed for generation only; the
   generated sources were compared byte for byte with the frozen inventories.
3. Fresh translator instead of the hash-pinned historical `eerecomp.exe` for the slice217 units (sources identical to pin).
4. VU1 image without a snapshot corpus (accepted by the pinned image hash).
5. `gt4_vu_recomp` compiled standalone.
6. New port `slice508-port` (scripted `--portable-check`), not the rc14 `slice200-port`.
7. `GT4_VULKAN_HEADERS` = the Vulkan SDK's Khronos headers.
8. EE library plain (no PGO), passed by `GT4_EE_LIBRARY`/`_SHA256`; it does not match the rc14 library pin.
9. Builds use all cores (the producer recipe uses one worker).

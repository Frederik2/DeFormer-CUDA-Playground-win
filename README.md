# DeFormer Multi-GPU 2.1

A Windows stem separator with a synchronized comparison player. Based on
[mryolkis/deformer](https://github.com/mryolkis/deformer) and Meta's DeFormer.
This independent fork adds multi-GPU scheduling, output options including Opus,
progress tracking and a WPF player with layer switching, remixing and export.

## Windows release

Download **DeFormer-2.1-Windows-x64.zip** from [Releases](https://github.com/Frederik2/DeFormer-CUDA-Playground-win/releases/latest).
Extract the entire ZIP into a writable folder and keep the Playback subfolder in place.

* Use a current NVIDIA driver and a GPU with compute capability 8.0 or higher.
* For the comparison player install the [x64 .NET 10 Desktop Runtime](https://dotnet.microsoft.com/en-us/download/dotnet/10.0).
* Keep deformer.exe beside deformer-gui.exe. For playback, Opus export or unsupported inputs, the app looks for FFmpeg locally, on PATH and in common install locations. If missing, it downloads [Gyan Essentials](https://www.gyan.dev/ffmpeg/builds/), verifies the published SHA-256, and extracts ffmpeg.exe into the app folder.
* Start deformer-gui.exe. Allow disk space and internet access for the first model and missing CUDA libraries. These are cached for reuse.

## New in 2.1

* Open Opus and video files. FFmpeg reads the first audio stream if native decoding fails.
* See completed segments and file assignments for each GPU.
* Load comparison layers in parallel. Compatible WAVs play directly. Decoded previews use bounded RAM and temporary files that Windows removes on close.
* Drag the larger Switch handle or use either row of digits (Num Lock on for keypad digits). Press 0 for the first visible layer.
* The English interface hides language controls. Mint lettering identifies the GUI and gray lettering identifies the CLI.

## Build on Windows x64

Install current stable Rust with Cargo, a matching C++ linker and Windows resource
compiler (MSVC with Windows SDK or GNU with MinGW windres), and the .NET 10 SDK.
Run these commands from the source directory in PowerShell.

~~~powershell
cargo build --release --locked --bins
dotnet publish Host -c Release -o Playback
Copy-Item target/release/deformer.exe,target/release/deformer-gui.exe .
~~~

Keep the Playback directory beside them. Use a
writable application folder and an NVIDIA GPU with a compatible driver.
Run deformer-gui.exe. Missing model weights and CUDA runtime components
download separately on first use. Select ALL or a specific GPU, add audio or video,
choose stems and start separation. Open the player after the first track finishes.

## Development

Run cargo test --release for the standard tests. The upstream test fixtures
are included in the repository. Optional GPU tests require compatible hardware
and some require separately downloaded model weights. The Windows ZIP excludes
test data, models and preferences. README.en.md describes the original upstream version.

## Attribution

See LICENSE and NOTICE for the upstream attribution and CC BY-NC 4.0 terms.
Model weights, NVIDIA components, FFmpeg and other dependencies are distributed
separately under their respective terms.

Upscayl GPUI is a native Rust image upscaler. Open a photo, drop a folder, paste an image, or click **Try sample**. Choose a model, scale and output format, then press Enter. Esc stops a job and leaves completed exports in place. Processing runs locally.

Use a current stable Rust toolchain with Cargo, rustfmt and Clippy. Rust 1.100.1 was used for development. Run these commands from the directory containing this file.

```sh
cargo run --locked --release
cargo bundle
```

The first command starts the app. The second builds a release for the current machine and packages it under `target/bundle`. Use `cargo bundle --no-build` to package a release you have already built.

- On Apple silicon, build from an arm64 terminal with the Xcode Command Line Tools and macOS 14 or newer. Open `target/bundle/Upscayl.app`. The bundle is signed locally with an ad hoc identity. Automatic processing tries Core ML with the Neural Engine and GPU, then falls back to the Rust CPU engine.
- On Linux, use a C toolchain, pkg-config and the OpenSSL, Fontconfig, FreeType, X11, xkbcommon, xkbcommon-x11 and Wayland development libraries. GPUI can render with Vulkan or OpenGL. The executable is `target/bundle/Upscayl/upscayl`. The generated desktop entry points to this location. The terminal commands work without a display.
- On Windows, use the Rust MSVC toolchain, Visual Studio C++ build tools and a Windows SDK. The executable is `target/bundle/Upscayl/Upscayl.exe`. Linux and Windows can use a hardware GPU or the CPU. To choose a specific adapter, open **Settings → Processing → GPU**.

**AI model** shows the download size for the current scale. Use the download icon to install a model, or **Install all** to cache all eight weight files for offline use. Only model downloads require network access. Each built-in file is checked against its expected size and SHA-256 digest. **Settings → Processing → Model folder** opens the cache. Set `UPSCAYL_MODELS_DIR` or use `--models-dir` to change its location. The source links in the model picker open in your browser.

- PULSE Clean is the default for clean photos. PULSE Fast is the smallest option. Both have native 2× and 4× weights.
- Photo S and Photo M target everyday pictures and compressed JPEGs. Anime S and Illustration S target animation and drawn artwork. These four run at 4×.
- **Import PULSE** accepts compatible 2× and 4× PULSE `.safetensors` files. NCNN, ONNX and arbitrary neural network architectures are unsupported.

The image scale controls the final dimensions. A standard upscale uses one model pass followed by Lanczos resizing when needed. **Double Upscayl** runs two passes. For example, two 2× passes produce a 4× image. **Custom** accepts an exact width or an integer scale. The limit is 100 megapixels and 65,535 pixels per edge. WebP has a 16,383-pixel edge limit.

Open PNG, JPEG, WebP, TIFF, BMP or GIF. Animated inputs use the first frame. On macOS, Apple ImageIO also opens HEIC, HEIF and AVIF. These imports use the primary image, normalize the orientation, and convert to sRGB. Their original EXIF and ICC data are omitted on export. Export 8-bit PNG or WebP to keep transparency. JPEG uses a white background. Copying supported EXIF and ICC metadata is optional. EXIF can contain a photo's location. Outputs default to the source folder and use a numbered name if needed. Samples and pasted images default to `Pictures/Upscayl`. Set a separate output folder when processing a directory repeatedly.

Press S, L or D for the split, lens or side-by-side comparison. Drag the divider, pinch or use the mouse wheel to zoom, and drag a zoomed image to pan. Space toggles the original. Press 0 to fit, 1 for actual size, and F1 for the shortcut list.

For terminal use, run the executable directly or use Cargo.

```sh
cargo run --release --locked -- devices
cargo run --release --locked -- models --download all
cargo run --release --locked -- benchmark
cargo run --release --locked -- upscale crates/upscayl/assets/alpine-lake.jpg --model clean --scale 4 --output target/examples
cargo run --release --locked -- upscale --help
```

The CLI stays offline unless you pass `--download`. The model IDs are `clean`, `fast`, `photo`, `detail`, `anime` and `illustration`. Use `--adapter` with an ID printed by `devices` to select a GPU. Use `--engine cpu` for CPU-only inference.

To measure Core ML on your Mac, run this after `cargo bundle`.

```sh
target/bundle/Upscayl.app/Contents/MacOS/Upscayl benchmark --model clean --download --engine coreml
```

The benchmark uses the built-in 480 × 320 photo. It reports the engine used, first export time, mean repeat time and output megapixels per second. Times include decoding, inference and PNG export. They exclude model downloads and weight verification. The benchmark removes its temporary exports. By default, it tests every installed model for the requested scale. Use `--scale 2` for 2× output or `--runs 5` for five repeats. Choosing `--engine coreml` requires Core ML to load and predict successfully. Core ML decides which operations run on the Neural Engine, GPU or CPU.

Run `cargo format`, `cargo lint`, `cargo typecheck` and `cargo tests` for the offline checks. Set `UPSCAYL_MODELS_DIR` to a populated model folder and run `cargo test-images` for the integration tests. They compare the RGB channels produced by all eight native-scale models with independent ONNX Runtime reference pixels in `crates/upscayl-core/tests/fixtures`. On Apple silicon, the same command also checks that Automatic uses Core ML for all eight files, with a mean channel error of at most one 8-bit level and a maximum error of eight levels. On Linux and Windows, set `UPSCAYL_GPU_TEST_MODELS` to the same directory to include GPU comparisons in `cargo tests`.

The workspace pins GPUI 0.3.15. Two small local Cargo patches cover the exact interfaces it needs. `gpui-metal-layout` derives the Metal shader data types from GPUI's Rust declarations during macOS builds. `xdg-option` supplies option membership for the Linux directory parser. When upgrading GPUI, check the generated Metal layouts against the new scene and renderer types before changing the version pin.

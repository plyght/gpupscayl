Upscayl GPUI is a native Rust image upscaler. Open a photo, drop a folder, paste an image, or click **Try sample**. Choose a model, scale and output format, then press Enter. Esc stops a job and leaves completed exports in place. Processing runs locally.

![The original photo on the left and a 4× PULSE Clean export on the right, captured on macOS 27](screenshots/macos-comparison.png)

The [Mac builds](https://github.com/plyght/gpupscayl/actions/workflows/mac.yml) include Apple Silicon app bundles, window screenshots, and measurements from macOS 26 and 27. Choose a successful run and download the artifact for your OS. Each download includes the four small PULSE Clean and Fast models for offline use. The apps are ad hoc signed and have no Apple notarization. Gatekeeper may block a downloaded copy.

On Mac, GPUI draws the viewer and hosts native AppKit switches, sliders, segmented controls, buttons and a zoom menu. Open [Settings](screenshots/macos-settings.png) with `⌘,` on Mac or `Ctrl+,` on Linux and Windows. It opens in its own window, and changes apply immediately. Close it with `⌘W` or `Ctrl+W` to keep working in the editor. macOS 26 and later use the system’s Liquid Glass button style. File and folder selection uses the system picker. With the Metal Toolchain available, `cargo bundle` compiles GPUI’s shaders during the build. Otherwise GPUI compiles them at startup.

Use a current stable Rust toolchain with Cargo, rustfmt and Clippy. Rust 1.100.1 was used for development. Run these commands from the directory containing this file.

```sh
cargo run --locked --release
cargo bundle
```

The first command starts the app. The second builds a release for the current machine and packages it under `target/bundle`. Add `--with-models` to download and bundle 4.03 MB of verified PULSE weights in `target/bundle-offline` for use without a network connection. Both variants accept `--no-build` to package an existing release.

- On Apple silicon, build from an arm64 terminal with the Xcode Command Line Tools and macOS 14 or newer. Open `target/bundle/Upscayl.app`. The bundle is signed locally with an ad hoc identity. Automatic processing tries Core ML with the Neural Engine and GPU, then falls back to the Rust CPU engine.
- On Linux, use a C toolchain, pkg-config and the OpenSSL, Fontconfig, FreeType, X11, xkbcommon, xkbcommon-x11 and Wayland development libraries. GPUI can render with Vulkan or OpenGL. The executable is `target/bundle/Upscayl/upscayl`. The generated desktop entry points to this location. The terminal commands work without a display.
- On Windows, use the Rust MSVC toolchain, Visual Studio C++ build tools and a Windows SDK. The executable is `target/bundle/Upscayl/Upscayl.exe`. Linux and Windows can use a hardware GPU or the CPU. To choose a specific adapter, open **Settings → Processing → GPU**.

Click the current **AI model** to see descriptions and download sizes for the selected scale. Use the download icon to install a model, or **Install all** to cache all eight weight files for offline use. The model cache takes precedence over bundled weights. Only model downloads require network access. Each built-in file is checked against its expected size and SHA-256 digest. **Settings → Processing → Model folder** opens the cache. Set `UPSCAYL_MODELS_DIR` or use `--models-dir` to change its location. The source links in the model picker open in your browser.

- PULSE Clean is the default for clean photos. PULSE Fast is the smallest option. Both have native 2× and 4× weights.
- Photo S and Photo M target everyday pictures and compressed JPEGs. Anime S and Illustration S target animation and drawn artwork. These four run at 4×.
- **Import PULSE** accepts compatible 2× and 4× PULSE `.safetensors` files. NCNN, ONNX and arbitrary neural network architectures are unsupported.

The image scale controls the final dimensions. A standard upscale uses one model pass followed by Lanczos resizing when needed. **Double Upscayl** runs two passes. For example, two 2× passes produce a 4× image. **Custom** accepts an exact width or an integer scale. The limit is 100 megapixels and 65,535 pixels per edge. WebP has a 16,383-pixel edge limit.

Open PNG, JPEG, WebP, TIFF, BMP or GIF. Animated inputs use the first frame. On macOS, Apple ImageIO also opens HEIC, HEIF and AVIF. These imports use the primary image, normalize the orientation, and convert to sRGB. Their original EXIF and ICC data are omitted on export. Export 8-bit PNG or WebP to keep transparency. JPEG uses a white background. Copying supported EXIF and ICC metadata is optional. EXIF can contain a photo's location. Outputs default to the source folder and use a numbered name if needed. Samples and pasted images default to `Pictures/Upscayl`. Set a separate output folder when processing a directory repeatedly.

Press S, L or D for the split, lens or side-by-side comparison. Drag the divider, pinch or use the mouse wheel to zoom, and drag a zoomed image to pan. Space toggles the original. Press 0 to fit, 1 for actual size, and F1 for the shortcut list.

The app builds a preview up to 2560 pixels on its longest edge in the background and loads extra detail when you zoom. On Apple Silicon, ImageIO can downsample large, unprofiled baseline JPEGs during decoding. The export always starts from the source image.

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

Use the release binary to time the window separately from inference. The first command below opens the window and exits without downloading anything. The full profile uses temporary preferences and output files, loads the sample, creates a 4× JPEG, and exercises split, lens, pan and zoom. On macOS, `--screenshots` captures the editor and its separate Settings window. Run the timing test without this option to exclude screen capture work.

```sh
app=target/bundle/Upscayl.app/Contents/MacOS/Upscayl
"$app" profile-ui --startup-only --report target/launch.json
"$app" profile-ui --startup-only --input crates/upscayl/assets/alpine-lake.jpg --report target/photo.json
"$app" models --download clean
"$app" profile-ui --frames 240 --report target/gestures.json --screenshots target/screenshots
```

Launch times start at entry to Rust `main`. `first_scene_ms` measures the first GPUI scene built on the CPU. `photo_scene_ms` measures the first scene that contains the requested image. `first_display_signal_ms` records entry to the first GPUI frame callback, before presentation. `frame_resumed_ms` includes the time until the measurement task runs again. These counters exclude OS launch checks and cannot measure when pixels reach the screen.

To check a ProMotion display, run `"$app" profile-ui --check-120hz --frames 600 --report target/promotion.json`. The check requires a reported refresh rate of at least 119.5 Hz. Each gesture must average at least 119 callbacks per second, build scenes for at least 99% of updates, finish at least 99% of scene builds within 8.33 ms and keep 99% of callback intervals within 12.5 ms. The report separates CPU work from callback timing. Power settings, temperature and the active display can limit the actual refresh rate. The hosted Mac displays report 60 Hz.

Run `cargo format`, `cargo lint`, `cargo typecheck` and `cargo tests` for the offline checks. Set `UPSCAYL_MODELS_DIR` to a populated model folder and run `cargo test-images` for the integration tests. They compare the RGB channels produced by all eight native-scale models with independent ONNX Runtime reference pixels in `crates/upscayl-core/tests/fixtures`. On Apple silicon, the same command also checks that Automatic uses Core ML for all eight files, with a mean channel error of at most one 8-bit level and a maximum error of eight levels. On Linux and Windows, set `UPSCAYL_GPU_TEST_MODELS` to the same directory to include GPU comparisons in `cargo tests`.

The workspace pins GPUI 0.3.15. Two small local Cargo patches cover the exact interfaces it needs. `gpui-metal-layout` derives the Metal shader data types from GPUI's Rust declarations during macOS builds. `xdg-option` supplies option membership for the Linux directory parser. When upgrading GPUI, check the generated Metal layouts against the new scene and renderer types before changing the version pin.

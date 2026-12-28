# Ladybird browser build instructions

## Build Prerequisites

Qt6.10+ development packages, nasm, additional build tools, and a C++23 capable compiler are required.

> [!NOTE]
> Some distributions still package a Qt6 older than 6.10; for example, Debian 13 (trixie) ships Qt 6.8 — so configuring against it fails. If your Qt6 is older than 6.10, install a newer one from a newer distribution release, or directly from the [Qt online installer](https://www.qt.io/download-open-source), and then point the build to it using `CMAKE_PREFIX_PATH`.

A Rust toolchain is also required. You can install it via [rustup](https://rustup.rs/).

We currently use gcc-16 and clang-22 in our CI pipeline. If these versions are not available on your system, see
[`find_compiler.py`](../Meta/Utils/find_compiler.py) for the minimum compatible version.

CMake 3.30 or newer must be available in $PATH.

Building the vcpkg dependencies on Linux, macOS, and FreeBSD requires [GNU Make 4.4 or newer](#gnu-make-44-or-newer).

---

### Debian/Ubuntu:

<!-- Note: If you change something here, please also change it in the `devcontainer/devcontainer.json` file. -->
```bash
sudo apt install autoconf autoconf-archive automake build-essential ccache cmake curl fonts-liberation2 git glslang-tools libdrm-dev libgl1-mesa-dev libncurses-dev libpipewire-0.3-dev libpulse-dev libtool libwayland-dev libxcb-icccm4-dev libxss-dev nasm ninja-build pkg-config python3-venv qt6-base-dev qt6-positioning-dev qt6-tools-dev-tools qt6-wayland tar unzip zip
```

#### GNU Make 4.4 or newer

Ports can run either `make` or `gmake`. On Linux and macOS, the build checks the first `make` on `PATH` and, if present, the first `gmake`. Both must be GNU Make 4.4 or newer. FreeBSD only needs `gmake`.

Ubuntu 22.04, Ubuntu 24.04, and Debian 12 ship GNU Make 4.3. After installing the packages above, run these commands from the Ladybird source directory to install GNU Make 4.4.1 as `make` and link `gmake` to it:

```bash
./Meta/install-make.sh "$HOME/.local"
export PATH="$HOME/.local/bin:$PATH"
make --version
gmake --version
```

Add the `export` line to your shell’s startup file to keep that version first on `PATH` in new terminals.

#### CMake 3.30 or newer:

- Recommendation: Install `CMake 3.30` or newer from [Kitware's apt repository](https://apt.kitware.com/):

> [!NOTE]
> Kitware’s apt repository is Ubuntu-only.

```bash
# Add Kitware GPG signing key
wget -O - https://apt.kitware.com/keys/kitware-archive-latest.asc 2>/dev/null | gpg --dearmor - | sudo tee /usr/share/keyrings/kitware-archive-keyring.gpg >/dev/null

# Optional: Verify the GPG key manually

# Use the key to authorize an entry for apt.kitware.com in apt sources list
echo "deb [signed-by=/usr/share/keyrings/kitware-archive-keyring.gpg] https://apt.kitware.com/ubuntu/ $(lsb_release -sc) main" | sudo tee /etc/apt/sources.list.d/kitware.list

# Update apt package list and install cmake
sudo apt update -y && sudo apt install cmake -y
```

#### C++23-capable compiler:

- Recommendation: Install clang from [LLVM's apt repository](https://apt.llvm.org/):

```bash
# Add LLVM GPG signing key
sudo wget -O /usr/share/keyrings/llvm-snapshot.gpg.key https://apt.llvm.org/llvm-snapshot.gpg.key

# Optional: Verify the GPG key manually

# Use the key to authorize an entry for apt.llvm.org in apt sources list
echo "deb [signed-by=/usr/share/keyrings/llvm-snapshot.gpg.key] https://apt.llvm.org/$(lsb_release -sc)/ llvm-toolchain-$(lsb_release -sc)-22 main" | sudo tee -a /etc/apt/sources.list.d/llvm.list

# Update apt package list and install clang and associated packages
sudo apt update -y && sudo apt install clang-22 clangd-22 clang-tools-22 clang-format-22 clang-tidy-22 lld-22 -y
```

- Alternative: Install gcc from [Ubuntu Toolchain PPA](https://launchpad.net/~ubuntu-toolchain-r/+archive/ubuntu/test):

```bash
sudo add-apt-repository ppa:ubuntu-toolchain-r/test
sudo apt update && sudo apt install g++-16 libstdc++-16-dev
```

### Arch Linux/Manjaro:

```
sudo pacman -S --needed autoconf-archive base-devel ccache cmake curl git less libgl libpipewire libpulse nasm ninja python qt6-base qt6-positioning qt6-tools ttf-liberation tar unzip wayland xcb-util-wm zip
```

### Fedora or derivatives:

```
sudo dnf install autoconf-archive automake ccache cmake curl git glslang libdrm-devel liberation-sans-fonts libglvnd-devel libtool libXScrnSaver-devel make nasm ncurses-devel ninja-build patchelf perl-FindBin perl-IPC-Cmd perl-lib perl-Time-Piece pipewire-devel pulseaudio-libs-devel qt6-qtbase-devel qt6-qtpositioning-devel qt6-qttools-devel qt6-qtwayland-devel tar unzip xcb-util-wm-devel zip zlib-ng-compat-static
```

### openSUSE:

```
sudo zypper install autoconf-archive automake ccache cmake curl gcc16 gcc16-c++ git liberation-fonts libglvnd-devel libpulse-devel libtool make nasm ncurses-devel ninja pipewire-devel qt6-base-devel qt6-positioning-devel qt6-tools-devel qt6-wayland-devel tar unzip xcb-util-wm-devel zip
```

On Leap 15.6, follow the [GNU Make installation instructions](#gnu-make-44-or-newer) above.

If one or more of the base repository packages are flagged as having an out-of-date version during the build process, you may need add the `devel:tools:building` repository. For example, on Leap 15.6, the `autoconf` package might be version 2.69, whereas the `gperf` package requires 2.70 to build.

For Leap 15.6, run the following command to add this repo (you will need to adjust the URL for other openSUSE versions):

```
sudo zypper addrepo https://download.opensuse.org/repositories/devel:tools:building/15.6/devel:tools:building.repo
sudo zypper refresh
```

Below is an example printout that might be received depending which versions of autoconf are available for installation:

```
> sudo zypper install autoconf
Loading repository data...
Reading installed packages...
'autoconf' is already installed.
There is an update candidate for 'autoconf' from vendor 'obs://build.opensuse.org/devel:tools', while the current vendor is 'SUSE LLC <https://www.suse.com/>'. Use 'zypper install autoconf-2.72-80.d_t_b.1.noarch' to install this candidate.
Resolving package dependencies...
Nothing to do.
> sudo zypper install autoconf-2.72-80.d_t_b.1.noarch
```

The build process requires at least python3.7; openSUSE Leap only features Python 3.6 as default, so it is recommendable to install the package `python312` and create a virtual environment (venv) in this case.

A virtual environment can be created in your home directory and once the `source` command is issued `python3 --version` will show that the current version is python 3.12 within the virtual environment shell session.
```
python3.12 -m venv ~/python312_venv
source ~/python312_venv/bin/activate
python3 --version
```

This virtual environment can be created once and reused in future shell sessions by sourcing the generated file `~/python312_venv/bin/activate` again.

### Void Linux:

```
sudo xbps-install -Su # (optional) ensure packages are up to date to avoid "Transaction aborted due to unresolved dependencies."
sudo xbps-install -S git bash gcc python3 curl cmake libtool zip unzip linux-headers make pkg-config autoconf automake autoconf-archive nasm ncurses-devel MesaLib-devel ninja pipewire-devel pulseaudio-devel qt6-base-devel qt6-position-devel qt6-tools-devel qt6-wayland-devel xcb-util-wm-devel
```

### NixOS or with Nix:

A Nix development shell is maintained [here](https://github.com/nix-community/nix-environments/tree/master/envs/ladybird),
in the [nix-environments](https://github.com/nix-community/nix-environments/) repository. If you encounter any problems
building with Nix, please create an issue there.

### macOS:

Xcode 26 or newer is required to build Ladybird. Install it from the App Store, open it once to finish its setup, and
then install the other dependencies:

```
brew install autoconf autoconf-archive automake ccache cmake libtool make nasm ninja pkg-config
```

Homebrew and MacPorts install GNU Make as `gmake`. When `make` is Xcode’s `/usr/bin/make`, the dependency build uses `libexec/gnubin/make` from the same installation as `gmake`. If your installation only provides `gmake`, put GNU Make 4.4 or newer on `PATH` as `make` ahead of `/usr/bin`.

If you wish to build with clang from homebrew instead of the one of Xcode:
```
brew install llvm@22
```

> [!NOTE]
> It is recommended to add your terminal application (i.e. Terminal.app or iTerm.app) to the system list of developer tools.
> Doing so will reduce slow startup time of freshly compiled binaries, due to macOS validating the binary on its first run.
> This can be done in the "Developer Tools" section of the "Privacy & Security" system settings.

### Windows:

Ladybird builds natively on Windows with Clang-CL. It can also be built in WSL2, like on Linux.

#### WSL2
- Create a WSL2 environment using one of the Linux distros listed above. Ubuntu or Fedora is recommended.

- Install the required packages for the selected Linux distro in the WSL2 environment.

WSL1 is known to have issues. If you run into problems, please use WSL2.

MinGW/MSYS2 are not supported.

#### Clang-CL

In order to get pkg-config available for the vcpkg install, you can use Chocolatey to install it.
To install Chocolatey, see `https://chocolatey.org/install`.

Then Install pkg-config using chocolatey.
```
choco install pkgconfiglite -y
```
In a VS command prompt build using ladybird.py:
```
py Meta\ladybird.py build
```

Windows gives the browser no console, so one that is started directly prints nothing to the terminal it was started
from. `ladybird.py run` has it print there by setting `LADYBIRD_ATTACH_CONSOLE` for it. To see the output of a browser
that is started another way, set that variable as well, or redirect the output to a file or a pipe.

### FreeBSD

```
pkg install autoconf-archive automake autoconf bash cmake ccache curl gmake gn libdrm libtool libxcb libxkbcommon libX11 libXrender libXi nasm ninja patchelf pkgconf pulseaudio python3 qt6-base qt6-positioning tar unzip zip
```
> [!NOTE]
> `zip`, `unzip`, and `tar` are required by the vcpkg bootstrap step. If any of these are missing,
> the build will fail with a Python `CalledProcessError` traceback rather than a clear error message.

## Build steps

### Using ladybird.py

The simplest way to build and run ladybird is via the ladybird.py script:

```bash
# From /path/to/ladybird
./Meta/ladybird.py run
```

On macOS, to build using clang from homebrew:
```bash
CC=$(brew --prefix llvm)/bin/clang CXX=$(brew --prefix llvm)/bin/clang++ ./Meta/ladybird.py run
```

You may also choose to start it in `gdb` using:
```bash
./Meta/ladybird.py gdb ladybird
```

The above commands will build a Release version of Ladybird. To instead build a Debug version, run the
`Meta/ladybird.py` script with the value of the `BUILD_PRESET` environment variable set to `Debug`, like this:

```bash
BUILD_PRESET=Debug ./Meta/ladybird.py run
```

Note that debug symbols are available in both Release and Debug builds.

If you want to run other applications, such as the JS REPL or the WebAssembly REPL, specify an executable with
`./Meta/ladybird.py run <executable_name>`.

To launch an existing binary without configuring, preparing dependencies, or building, use `--no-build`:

```bash
./Meta/ladybird.py run --no-build
./Meta/ladybird.py run --no-build js --evaluate 'console.log(1 + 1)'
./Meta/ladybird.py run --no-build --preset Debug js
```

Put `--no-build` before the executable name; arguments after the name are passed to the executable.
The command uses the selected preset's existing build and retains the usual runtime environment,
including sanitizer options. It does not update the binary or change its build configuration.

### The User Interfaces

Ladybird is built with a [Qt](https://doc.qt.io/qt-6/) browser frontend on all platforms.

### Build error messages you may encounter

The section lists out some particular error messages you may run into, and explains how to deal with them.

#### Unable to find a build program corresponding to "Ninja"

This error message is a red herring. We use vcpkg to manage our third-party dependencies, and this error is logged when
something went wrong building those dependencies. The output in your terminal will vary depending on what exactly went
wrong, but it should look something like:

```
error: building skia:x64-linux failed with: BUILD_FAILED
Elapsed time to handle skia:x64-linux: 1.6 s

-- Running vcpkg install - failed
CMake Error at Build/vcpkg/scripts/buildsystems/vcpkg.cmake:899 (message):
  vcpkg install failed.  See logs for more information:
  Build/release/vcpkg-manifest-install.log
Call Stack (most recent call first):
  /usr/share/cmake-3.30/Modules/CMakeDetermineSystem.cmake:146 (include)
  CMakeLists.txt:15 (project)

CMake Error: CMake was unable to find a build program corresponding to "Ninja".  CMAKE_MAKE_PROGRAM is not set.  You probably need to select a different build tool.
-- Configuring incomplete, errors occurred!  See logs for more information:
  Build/release/vcpkg-manifest-install.log
```

If the error is not immediately clear from the terminal output, be sure to check the specified `vcpkg-manifest-install.log`.
for more information.

### Resource files

Ladybird requires resource files from the ladybird/Base/res directory in order to properly load
icons, fonts, and other theming information. These files are copied into the build directory by
special CMake rules. The expected location of resource files can be tweaked by packagers using
the standard CMAKE_INSTALL_DATADIR variable. CMAKE_INSTALL_DATADIR is expected to be a path relative
to CMAKE_INSTALL_PREFIX. If it is not, things will break.

PDF viewing also requires the PDF.js distribution. The vcpkg port and Flatpak module provide it.
For other builds, use the version pinned in `vcpkg.json` and apply
[`0001-ladybird-embed.patch`](../Meta/CMake/vcpkg/overlay-ports/pdfjs/0001-ladybird-embed.patch).
Install the patched distribution under `<prefix>/share/pdfjs` and add that prefix to `CMAKE_PREFIX_PATH`,
or set `PDFJS_DIR` directly to the directory containing `build/pdf.mjs` and `web/`.
If PDF.js is unavailable, PDF-dependent tests are skipped. In a build configured with PDF.js, the JBIG2
test checks that its Wasm decoder is present and valid, and renders an image with both Wasm enabled and
the JavaScript fallback forced.

### Custom CMake build directory

The script Meta/ladybird.py and the Release preset in CMakePresets.json both define a build directory of
`Build/release`. For distribution purposes, or when building multiple configurations, it may be useful to create a custom
CMake build directory.

The install rules in UI/cmake/InstallRules.cmake define which binaries and libraries will be
installed into the configured CMAKE_PREFIX_PATH or path passed to ``cmake --install``.

Note that when using a custom build directory rather than Meta/ladybird.py, the user may need to provide a suitable C++
compiler (see [Build Prerequisites](BuildInstructionsLadybird.md#build-prerequisites)) via the CMAKE_C_COMPILER and
CMAKE_CXX_COMPILER cmake options.

```
cmake --preset Release -B MyBuildDir
# optionally, add -DCMAKE_CXX_COMPILER=<suitable compiler> -DCMAKE_C_COMPILER=<matching c compiler>
cmake --build --preset Release MyBuildDir
ninja -C MyBuildDir run-ladybird
```

### Building with limited system memory

The default build mode will run as many build steps in parallel as possible, which includes link steps;
this may be an issue for users with limited system memory (or users building with fat LTO in general).
If you wish to reduce the number of parallel link jobs, you may use the LAGOM_LINK_POOL_SIZE cmake option
to set a maximum limit for the number of parallel link jobs.

```
cmake --preset Release -B MyBuildDir -DLAGOM_LINK_POOL_SIZE=2
```

### Running manually

The Meta/ladybird.py script will execute the `run-ladybird` and `debug-ladybird` custom targets.
If you don't want to use the ladybird.py script to run the application, you can run the following commands:

To automatically run in gdb:
```
ninja -C Build/release debug-ladybird
```

To run without ninja rule on non-macOS systems:
```
./Build/release/bin/ladybird
```

To run without ninja rule on macOS:
```
open -W --stdout $(tty) --stderr $(tty) ./Build/release/bin/Ladybird.app

# Or to launch with arguments:
open -W --stdout $(tty) --stderr $(tty) ./Build/release/bin/Ladybird.app --args https://ladybird.dev
```

### Debugging with CLion

Ladybird should be built with debug symbols first. This can be done by adding `-DCMAKE_BUILD_TYPE=Debug` to the cmake command line,
or selecting the Build Type Debug in the CLion CMake profile.

After running Ladybird as suggested above with `./Meta/ladybird.py run ladybird`, you can now in CLion use Run -> Attach to Process to connect. If debugging layout or rendering issues, filter the listing that opens for `ladybird-render` and attach to that.

Now breakpoints, stepping and variable inspection will work.

### Debugging with Xcode or Instruments on macOS

If all you want to do is use Instruments, then an Xcode project is not required.

Simply run the `ladybird.py` script as normal with a debug-style build. The build automatically signs the app bundle
with entitlements that include `get-task-allow` for debugger and Instruments attachment.

Now you can open the Instruments app and point it to the Ladybird app bundle.

Building the project with Xcode is not supported. The Xcode project generated by CMake does not properly execute custom
targets, and does not handle all target names in the project.

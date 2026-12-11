# Testing Ladybird

Tests are located in `Tests/`, with a directory for each library.

Every feature or bug fix added to LibWeb should have a corresponding test in `Tests/LibWeb`.
The test should be either a Text, Layout, Ref, or Screenshot test depending on the feature.
Tests of internal C++ code go in their own `TestFoo.cpp` file in `Tests/LibWeb`.

## Running Tests

> [!NOTE]
> To reproduce a CI failure, see the section on [Running with Sanitizers](#running-with-sanitizers).

The easiest way to run tests is to use the `ladybird.py` script. The LibWeb tests are registered with CMake as a test in
`UI/CMakeLists.txt`. Using the built-in test filtering, you can run all tests with `Meta/ladybird.py test` or run
just the LibWeb tests with `Meta/ladybird.py test LibWeb`. The second way is to invoke the `test-web` test runner
directly with `Meta/ladybird.py run test-web`.

A third way is to invoke `ctest` directly. The simplest method is to use the `Release` preset from `CMakePresets.json`:

```sh
cmake --preset Release
cmake --build --preset Release
ctest --preset Release
```

Note that some tests require the `LADYBIRD_SOURCE_DIR` environment variable to be set to the root of the ladybird source tree.

```sh
# /path/to/ladybird repository
export LADYBIRD_SOURCE_DIR=${PWD}
```

The tests can be run via ninja after doing a build.

```sh
cd Build/release
ninja
ninja test
```

To see the stdout/stderr output of failing tests, the recommended way is to set the environment variable [`CTEST_OUTPUT_ON_FAILURE`](https://cmake.org/cmake/help/latest/manual/ctest.1.html#options) to 1.

```sh
CTEST_OUTPUT_ON_FAILURE=1 ninja test

# or, using ctest directly...
ctest --output-on-failure
```

### C++ unit tests

Ordinary unit tests share one executable per library. Each original test source runs in a separate
process so its setup function and process-wide state remain isolated. As many of these processes run
at once as there are cores, or as `--jobs` says, and the output of each is printed as a whole.
Dedicated runners such as `test-js` and `test-web`, custom event-loop runners, and incompatible Rust
panic fixtures remain separate.

LibTest executables accept `--list`, an optional case-name pattern, and `--suite` to select a suite
by its source file name without the extension:

```sh
cmake --build Build/release --target TestLibTest
Build/release/bin/TestLibTest --list
Build/release/bin/TestLibTest --suite TestGenerator
Build/release/bin/TestLibTest 'TestGenerator::*'
```

Build the library's executable to link its sources, and use `--suite` to select the tests from a source file.

LibWebView's headless browser integration tests also run through `TestLibWebView`, with a fresh application
and temporary configuration for each case. The target builds the helper processes and resources they need.
For example, from the source directory:

```sh
cmake --build Build/release --target TestLibWebView
LADYBIRD_SOURCE_DIR="$PWD" Build/release/bin/TestLibWebView --suite TestFavicon
```

### JavaScript tests

Build `test-js` to build the runtime runner and `js`, and prepare the shared
AST/bytecode snapshot runner. From the build directory, run:

```sh
ninja test-js
./bin/test-js
./bin/test-js --suite runtime -f array
./bin/test-js --suite ast --suite bytecode -f class
./bin/test-js --suite bytecode --rebaseline -f class
```

Set `LADYBIRD_SOURCE_DIR` to the repository root before running the command.
Without `--suite`, the command runs runtime, AST, and bytecode tests, continuing
through suite failures and returning a nonzero status if any suite fails.
CTest registers this as a single `test-js` test.

`-f` / `--filter` accepts repeatable, case-insensitive substring globs across
all selected suites. `--jobs N` controls snapshot parallelism. `--rebaseline`
updates only the selected snapshot expectations; without `--suite`, it updates
both AST and bytecode expectations. It never updates expectations for a script
that exits unsuccessfully.

`-j` / `--json` produces one JSON document with `suites` and `failed_suites`.
`--per-file` includes individual runtime results. When selecting only
`--suite runtime`, both options retain the original runtime JSON format.
`--test262-parser-tests` selects only the runtime suite and retains its JSON
format for the test262 results collector.
Additional runtime options and custom test roots are forwarded to the runtime
runner, `test-js-runtime`; use `--suite runtime --help-runtime` to list its
options.

For a native debugging session, run `test-js-runtime` directly with the
original runtime options.

### Inspecting test-web results

At the end of a run, `test-web` prints the location of its results directory.
Open `index.html` there for the interactive report, or summarize the saved
results from the repository root:

```sh
python3 Meta/test-results.py Build/release/path-to-results
python3 Meta/test-results.py Build/release/path-to-results --details -f your-test
```

The summary lists failed, timed out, and crashed tests with artifact paths and
suggested rerun commands. `--details` also prints text diffs and captured logs,
including helper process logs for the whole run. The optional filter is a
substring of the artifact name; it does not change the run's summary counts.
The reader accepts either a results directory or its `results.js` file and
does not execute the JavaScript or rerun tests. A successful read exits with
status zero even when the saved run contains failures.

Rerun commands are intended for the original build directory. Restore any
custom options from the recorded invocation, such as the test root, timeouts,
or repetition count. The reader uses this checkout's `Tests/LibWeb` to
distinguish query variants from literal `@` characters in filenames; use
`--test-root` for a different source tree. Repeated results omit the `run-N/`
artifact prefix when constructing the filter. No rerun command is suggested
if the corresponding source file cannot be found.

### Running with Sanitizers

CI runs host tests with Address Sanitizer and Undefined Sanitizer instrumentation enabled. These tools catch many
classes of common C++ errors, including memory leaks, out of bounds access to stack and heap allocations, and
signed integer overflow. For more info on the sanitizers, check out the Address Sanitizer [wiki page](https://github.com/google/sanitizers/wiki),
or the Undefined Sanitizer [documentation](https://clang.llvm.org/docs/UndefinedBehaviorSanitizer.html) from clang.

Note that a sanitizer build will take significantly longer than a non-sanitizer build, and will mess with caches in tools
such as `ccache`. The sanitizers can be enabled with the `-DENABLE_FOO_SANITIZER` set of flags.

The simplest way to enable sanitizers is to use the `Sanitizer` preset.

```sh
cmake --preset Sanitizer
cmake --build --preset Sanitizer
ctest --preset Sanitizer
```

Or from a Lagom build:

To ensure that the test behaves the same way as CI, make sure to set the ASAN_OPTIONS and UBSAN_OPTIONS appropriately.
The Sanitizer test preset already sets these environment variables.

```sh
export ASAN_OPTIONS='strict_string_checks=1:check_initialization_order=1:strict_init_order=1:detect_stack_use_after_return=1:allocator_may_return_null=1'
export UBSAN_OPTIONS='print_stacktrace=1:print_summary=1:halt_on_error=1'
cmake -GNinja -B Build/lagom -DENABLE_ADDRESS_SANITIZER=ON -DENABLE_UNDEFINED_SANITIZER=ON
cd Build/lagom
ninja
CTEST_OUTPUT_ON_FAILURE=1 LADYBIRD_SOURCE_DIR=${PWD}/../.. ninja test
```

### Running the Web Platform Tests

The Web Platform Tests can be run with the `WPT.sh` script. This script can also be used to compare the results of two
test runs.

Example usage:

```sh
# Run the WPT tests then run them again, comparing the results from the two runs
./Meta/WPT.sh run --log expectations.log css
git checkout my-css-change
./Meta/WPT.sh compare --log results.log expectations.log css
```

```sh
# Pull the latest changes from the upstream WPT repository
./Meta/WPT.sh update
# Run all of the Web Platform Tests, outputting the results to results.log
./Meta/WPT.sh run --log results.log
```

### Importing Web Platform Tests

You can import certain Web Platform Tests (WPT) tests into your Ladybird clone (if they're tests of type that can be
imported - and especially if any code changes you're making cause Ladybird to pass any WPT tests it hasn't yet been
passing). Here's how:

```sh
./Meta/WPT.sh import html/dom/aria-attribute-reflection.html
```

That is, you give `./Meta/WPT.sh import` the path part of any `http://wpt.live/` URL for a WPT test you want to import.
It will then download both that test and any of its JavaScript scripts, copy those to the `Tests/LibWeb/<test-type>/input/wpt-import`
directory, run the test, and then in the `Tests/LibWeb/<test-type>/expected/wpt-import` directory, it will create a file
with the expected results from the test.

## Writing tests

Running the following python script to create new test files with correct boilerplate:

```python
./Tests/LibWeb/add_libweb_test.py your-new-test-name test_type
```

The accepted `test_type` values are "Text", "Layout", "Ref", and "Screenshot".

This will create a new test HTML file in `Tests/LibWeb/<test_type>/input` with along with a corresponding expectations
file in the appropriate directory in `Tests/LibWeb/<test_type>/expected`.

After you update/replace the generated boilerplate in your `your-new-test-name.html` test file with your actual test,
you will need to regenerate the corresponding expectations file to match the actual output from your updated test.

For Text or Layout tests, you can "rebaseline" the tests to regenerate the expectation file:

```bash
./Meta/ladybird.py run test-web --rebaseline -f Text/input/your-new-test-name.html
```

For Ref tests, supply the equivalently rendering HTML manually. For Screenshot tests, generate the expected PNG as
described below.

### Text tests

Text tests are intended to test Web APIs that don't have a visual representation. They are written in JavaScript and
run in a headless browser. Each test has a test function in a script tag that exercises the API and prints expected
results using the `println` function. `println` calls are accumulated into an output test file, which is then
compared to the expected output file by the test runner.

Text tests can be either sync or async. Async tests should use the `done` callback to signal completion.
Async tests are not necessarily run in an async context, they simply require the test function to signal completion
when it is done. If an async context is needed to test the API, the lambda passed to `test` can be async.

### Layout

Layout tests compare the layout tree of a page with an expected one. They are best suited for testing layout code, but
are also used for testing some other features that have an observable effect on the layout. No JavaScript is needed -
once the page loads, the layout tree will be dumped automatically.

### Ref

Reference or "ref" tests compare a screenshot of the test page with one of a reference page. The test passes if the two
are identical or within the test's fuzzy budget. These tests are ideal for visual effects such as background images
or shadows. If you're finding it difficult to recreate the effect in the reference page, (such as for SVG or canvas,)
consider using a Screenshot test instead.

Each Ref test includes a special `<link rel="match" href="../expected/my-test-ref.html" />` tag, which the test runner
uses to locate the reference page. In this way, multiple tests can use the same reference.

A test can allow pixel differences with `<meta name="fuzzy" content="...">`. For each pixel, the comparison uses the
largest absolute difference across its red, green, blue, and alpha channels. Identical images always match.

- A two-part budget gives the allowed ranges for the largest difference and the number of differing pixels.
  For example, `0-2;0-200` allows up to 200 pixels to differ by up to 2. A single number denotes an exact value,
  so `2;200` requires a largest difference of 2 and exactly 200 differing pixels.
- A four-part budget gives two pairs of limits. `1;*;3;5000` allows any number of differing pixels, of which
  at most 5,000 may differ by more than 1. No pixel may differ by more than 3. Each limit can be written as
  `N` or `0-N`, and `*` or `0-*` means unlimited. The first difference limit must be smaller than the second.

In either form, each pair can use the names `maxDifference` and `totalPixels`. For example,
`maxDifference=1;totalPixels=*;maxDifference=3;totalPixels=5000` gives the same two-tier budget.

### Screenshot

A Screenshot test compares `Screenshot/input/<name>.html` with `Screenshot/expected/<name>.png`. An existing PNG
in `Screenshot/expected-<platform>/` takes precedence on that platform. A run on the reference painter can create
or update the PNG. The reference painter is currently Skia on the CPU, which is the painter used by a default run.

```bash
./Meta/ladybird.py run test-web --rebaseline -f Screenshot/input/your-new-test-name.html
```

`Tests/LibWeb/PainterBudgets.ini` names the painter that can write expected PNGs in `[Reference]`. Set `painter`
to `skia-cpu`, `skia-gpu`, or `wgpu`. A `wgpu` record can also require exact values for `backend`, `adapter_name`,
`driver`, `driver_info`, and `adapter_type` (`cpu`, `integrated`, `discrete`, `virtual`, or `other`). Use
`--painter=reference` to require the configured painter for a run. In a test root without this file, any painter
can write expected PNGs.

Other sections can give fuzzy budgets to a painter kind. The available kinds are `skia-cpu`, `skia-gpu`,
`lavapipe` (Vulkan on a CPU adapter), `warp` (DX12 on a CPU adapter), `metal`, and `gpu` (all other wgpu adapters).
Use a test-root-relative path under `Screenshot/input/` or `Ref/input/` as the key, omitting any variant suffix.
Use `*` for the default budget for Screenshot tests in that section. Write `key=value` without spaces around `=`,
using either fuzzy budget form described in [Ref](#ref) as the value.

To run tests on a real GPU, use `test-web --enable-features=wgpu_painting --painter=gpu`. Vulkan and DX12 GPU
adapters use budgets of the `gpu` kind. There are no `gpu` budgets yet, so differences from the stored pictures
fail when they exceed the test's own fuzzy budget.

On a non-reference painter, a Screenshot comparison or a Ref match can pass within the applicable painter budget
or the test's own fuzzy budget. A per-test painter budget replaces `*`. The reference painter and Ref mismatch
comparisons use the test's own fuzzy budget.

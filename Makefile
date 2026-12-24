# Keep the crate and lockfile in rust/ for existing Cargo users.
CARGO ?= cargo
PYTHON ?= python3
RUST_FLAGS := --locked --release --features embedded

.PHONY: build test test-rust test-original profiles run check-profiles endurance

build:
	cd rust && $(CARGO) build $(RUST_FLAGS)

test: test-rust test-original

test-rust: test-qualification
	cd rust && $(CARGO) test $(RUST_FLAGS)

test-original:
	$(PYTHON) -B -m unittest test_convostreamer test_faststart

profiles:
	cd rust && $(PYTHON) -B profiles.py

run:
	cd rust && CHECK_PROFILES=1 DSP_ENGINE=embedded $(CARGO) run $(RUST_FLAGS)

check-profiles:
	cd rust && $(CARGO) run $(RUST_FLAGS) -- --check-profiles

endurance: build
	cd rust && $(PYTHON) -B endurance.py

.PHONY: optimized unity-optimized
unity-optimized:
	cd rust && CARGO="$(CARGO)" $(PYTHON) -B optimized.py --unity

optimized:
	cd rust && CARGO="$(CARGO)" $(PYTHON) -B optimized.py

.PHONY: test-unity
test-unity: unity-optimized
	cd rust && $(PYTHON) -B test_unity_delivery.py

.PHONY: test-settings
test-settings: build
	DSPBRIDGE_BIN=rust/target/release/dspbridge-rust $(PYTHON) -B rust/test_settings.py

# All qualification work uses a disposable loopback workspace.
MODE ?= quick
RESULTS ?= $(CURDIR)/qualification-results/$(MODE)-$(shell date +%Y%m%d-%H%M%S)
HOURS ?= 8
.PHONY: qualify test-qualification
test-qualification:
	cd rust && $(PYTHON) -B -m unittest test_bench test_qualify

qualify: build test-qualification
	$(PYTHON) -B rust/qualify.py "$(MODE)" --hours "$(HOURS)" --output "$(RESULTS)" $(if $(PREVIOUS),--previous "$(PREVIOUS)") $(if $(ENCODER),--encoder "$(ENCODER)")

.PHONY: mac
mac:
	bash macos/build.sh

# Keep the crate and lockfile in rust/ for existing Cargo users.
CARGO ?= cargo
PYTHON ?= python3
RUST_FLAGS := --locked --release --features embedded

.PHONY: build test test-rust test-original profiles run

build:
	cd rust && $(CARGO) build $(RUST_FLAGS)

test: test-rust test-original

test-rust:
	cd rust && $(CARGO) test $(RUST_FLAGS)
	cd rust && $(PYTHON) -B -m unittest test_bench

test-original:
	$(PYTHON) -B -m unittest test_convostreamer test_faststart

profiles:
	cd rust && $(PYTHON) -B profiles.py

run:
	cd rust && DSP_ENGINE=embedded $(CARGO) run $(RUST_FLAGS)

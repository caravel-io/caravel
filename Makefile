.PHONY: all build run test clean fmt clippy doc release

all: build

build:
	docker build -t caravel .

agent: build
	docker run -it caravel caravel

server: build
	docker run -it caravel caravel-server

facts: build
	docker run -it caravel caravel-facts

release:
	cargo build --release

clean:
	cargo clean

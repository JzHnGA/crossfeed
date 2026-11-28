# Builds Crossfeed.driver, a macOS AudioServerPlugIn virtual output device.

SDK := $(shell xcrun --sdk macosx --show-sdk-path)
BUNDLE := Crossfeed.driver
BIN := $(BUNDLE)/Contents/MacOS/Crossfeed
PLIST := $(BUNDLE)/Contents/Info.plist
STAMP := .signed

.PHONY: all clean

all: $(STAMP)

$(BIN): CrossfeedPlugIn.c
	mkdir -p $(BUNDLE)/Contents/MacOS
	clang -dynamiclib $< -o $@ \
		-isysroot $(SDK) \
		-arch arm64 -arch x86_64 \
		-mmacosx-version-min=12.0 \
		-framework CoreAudio -framework CoreFoundation \
		-Wall -Werror

$(PLIST): Info.plist
	mkdir -p $(BUNDLE)/Contents
	cp Info.plist $@

# Ad-hoc sign the whole bundle (seals Info.plist too); coreaudiod will not
# load unsigned arm64 code.
$(STAMP): $(BIN) $(PLIST)
	codesign --force --sign - $(BUNDLE)
	touch $@

clean:
	rm -rf $(BUNDLE) $(STAMP)

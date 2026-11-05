# Builds Crossfeed.driver, a macOS AudioServerPlugIn virtual output device.

SDK := $(shell xcrun --sdk macosx --show-sdk-path)
BUNDLE := Crossfeed.driver
BIN := $(BUNDLE)/Contents/MacOS/Crossfeed

.PHONY: all clean

all: $(BIN) $(BUNDLE)/Contents/Info.plist

$(BIN): CrossfeedPlugIn.c
	mkdir -p $(BUNDLE)/Contents/MacOS
	clang -dynamiclib $< -o $@ \
		-isysroot $(SDK) \
		-F $(SDK)/System/Library/Frameworks \
		-framework CoreAudio -framework CoreFoundation \
		-Wall -Werror

$(BUNDLE)/Contents/Info.plist: Info.plist
	mkdir -p $(BUNDLE)/Contents
	cp Info.plist $@

clean:
	rm -rf $(BUNDLE)

# For the debian/rules of Danphe's Rust programs: their builds link the
# Skia that danphe-kit-skia holds prebuilt instead of building their own.
#
#   include /usr/share/danphe-kit/rust.mk
#   ...
#   $(call danphe_check_skia,<cargo target dir>)   # after the build

include /usr/share/dpkg/architecture.mk

export SKIA_BINARIES_URL = file:///usr/lib/$(DEB_HOST_MULTIARCH)/danphe-kit/skia/{tag}/skia-binaries-{key}.tar.gz
export SKIA_USE_SYSTEM_LIBRARIES = 1
export PDFIUM_LIB_DIR = /usr/lib/$(DEB_HOST_MULTIARCH)/danphe-kit/pdfium

# Fails unless the build took the prebuilt Skia: when the bindings miss the
# archive (other features, another version) they build Skia themselves.
danphe_check_skia = test -n "$$(find $(1) -path '*/skia-bindings-*/out/skia/key.txt' -print -quit)" \
	|| { echo "Error: the build made its own Skia instead of taking danphe-kit-skia's" >&2; exit 1; }

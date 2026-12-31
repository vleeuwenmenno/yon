#!/bin/sh
# Prints the Homebrew formula for a released version, which goes in the homebrew-tap repository.
# usage: homebrew.sh VERSION FILE    FILE is yon-VERSION-macos-universal.tar.gz
set -eu
sum=$(sha256sum "$2" | cut -d' ' -f1)
cat <<END
class Yon < Formula
  desc "Remote terminal for slow, lossy and distant links"
  homepage "https://github.com/vleeuwenmenno/yon"
  url "https://github.com/vleeuwenmenno/yon/releases/download/v$1/yon-$1-macos-universal.tar.gz"
  sha256 "$sum"
  license "GPL-3.0-only"

  depends_on :macos

  def install
    bin.install "yon"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/yon --version")
  end
end
END

# Homebrew formula for tenawa, for the owner's own tap.
#
# TEMPLATE. The words between double underscores are filled in at release time:
#
#   cargo run -p xtask -- formula --version <version> --base-url <address> \
#       --checksums <folder>/SHA256SUMS --out <tap>/Formula/tenawa.rb
#
# The command refuses to write a formula with a placeholder left in it. This
# file itself is never copied into a tap as it is.
class Tenawa < Formula
  desc "See and steer the terminals and agent sessions on your computers"
  homepage "__HOMEPAGE__"
  version "__VERSION__"
  license "Apache-2.0"

  on_macos do
    on_arm do
      url "__BASE_URL__/download/v__VERSION__/tenawa-aarch64-apple-darwin.tar.gz"
      sha256 "__SHA256_AARCH64_APPLE_DARWIN__"
    end
    on_intel do
      url "__BASE_URL__/download/v__VERSION__/tenawa-x86_64-apple-darwin.tar.gz"
      sha256 "__SHA256_X86_64_APPLE_DARWIN__"
    end
  end

  on_linux do
    on_arm do
      url "__BASE_URL__/download/v__VERSION__/tenawa-aarch64-unknown-linux-musl.tar.gz"
      sha256 "__SHA256_AARCH64_UNKNOWN_LINUX_MUSL__"
    end
    on_intel do
      url "__BASE_URL__/download/v__VERSION__/tenawa-x86_64-unknown-linux-musl.tar.gz"
      sha256 "__SHA256_X86_64_UNKNOWN_LINUX_MUSL__"
    end
  end

  def install
    # The archive holds one folder; Homebrew unpacks into it. LICENSE is
    # installed by Homebrew itself.
    bin.install "tenawa"
    prefix.install "THIRD-PARTY-NOTICES.md"
  end

  def caveats
    <<~EOS
      The next step is: tenawa setup
    EOS
  end

  test do
    assert_equal "tenawa #{version}", shell_output("#{bin}/tenawa --version").strip
  end
end

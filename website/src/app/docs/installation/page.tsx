import type { Metadata } from "next";
import Link from "next/link";

export const metadata: Metadata = {
  title: "Installation",
  description:
    "Install Turbo via Homebrew, the curl installer, or build from source with Rust and a C compiler, then verify the turbolang and turbo-lsp binaries.",
};

export default function InstallationPage() {
  return (
    <article className="text-gray-300 leading-relaxed font-[family-name:var(--font-geist-sans)]">
      <h1 className="text-4xl font-bold text-white mb-4">Installation</h1>
      <p className="text-lg text-gray-400 mb-8">
        Get Turbo up and running on your machine.
      </p>

      <h2 id="prerequisites" className="text-2xl font-bold text-white mt-10 mb-4">
        Prerequisites
      </h2>
      <ul className="list-disc list-inside space-y-2 mb-6">
        <li>
          <strong className="text-white">Rust</strong> (stable toolchain) --{" "}
          <a href="https://rustup.rs" className="text-[#00ff88] hover:underline">
            rustup.rs
          </a>
        </li>
        <li>
          <strong className="text-white">C compiler</strong> -- gcc or clang (for
          linking AOT binaries)
        </li>
      </ul>

      <h2 id="option-1-homebrew-macos" className="text-2xl font-bold text-white mt-10 mb-4">
        Option 1: Homebrew (macOS)
      </h2>
      <p className="mb-4">
        Install on macOS via Homebrew. The formula installs the CLI and LSP
        binaries from the release archive.
      </p>
      <pre className="bg-[#111118] border border-[#1a1a2e] rounded-lg p-4 mb-6 overflow-x-auto text-sm font-[family-name:var(--font-geist-mono)] text-gray-300">
        <code>{`brew tap ZVN-DEV/turbo
brew install turbo-lang`}</code>
      </pre>

      <h2 id="option-2-curl-installer" className="text-2xl font-bold text-white mt-10 mb-4">
        Option 2: Curl Installer
      </h2>
      <pre className="bg-[#111118] border border-[#1a1a2e] rounded-lg p-4 mb-6 overflow-x-auto text-sm font-[family-name:var(--font-geist-mono)] text-gray-300">
        <code>{`curl -fsSL https://raw.githubusercontent.com/ZVN-DEV/Turbo-Language/master/distribution/install.sh | bash`}</code>
      </pre>

      <h2 id="option-3-build-from-source" className="text-2xl font-bold text-white mt-10 mb-4">
        Option 3: Build from Source
      </h2>
      <pre className="bg-[#111118] border border-[#1a1a2e] rounded-lg p-4 mb-6 overflow-x-auto text-sm font-[family-name:var(--font-geist-mono)] text-gray-300">
        <code>{`# Clone the repository
git clone https://github.com/ZVN-DEV/Turbo-Language.git
cd Turbo-Language/turbo

# Build in release mode
cargo build --release -p turbo-cli -p turbo-lsp

# The binaries are at target/release/turbolang and target/release/turbo-lsp`}</code>
      </pre>

      <h2 id="add-to-path" className="text-2xl font-bold text-white mt-10 mb-4">
        Add to PATH
      </h2>
      <p className="mb-4">
        Add the Turbo binary to your shell&apos;s PATH so you can use it from
        anywhere:
      </p>
      <pre className="bg-[#111118] border border-[#1a1a2e] rounded-lg p-4 mb-6 overflow-x-auto text-sm font-[family-name:var(--font-geist-mono)] text-gray-300">
        <code>{`# Add to ~/.bashrc, ~/.zshrc, or equivalent
export PATH="$HOME/Turbo-Language/turbo/target/release:$PATH"`}</code>
      </pre>

      <h2 id="verify-installation" className="text-2xl font-bold text-white mt-10 mb-4">
        Verify Installation
      </h2>
      <pre className="bg-[#111118] border border-[#1a1a2e] rounded-lg p-4 mb-6 overflow-x-auto text-sm font-[family-name:var(--font-geist-mono)] text-gray-300">
        <code>{`turbolang --version
command -v turbo-lsp`}</code>
      </pre>
      <p className="mb-6">
        You should see the current version number from the CLI and confirm the
        LSP server binary is available for editors.
      </p>

      <h2 id="editor-support" className="text-2xl font-bold text-white mt-10 mb-4">
        Editor Support
      </h2>
      <p className="mb-4">
        Install the{" "}
        <strong className="text-white">Turbo VS Code extension</strong> for
        syntax highlighting, snippets, and LSP integration:
      </p>
      <pre className="bg-[#111118] border border-[#1a1a2e] rounded-lg p-4 mb-6 overflow-x-auto text-sm font-[family-name:var(--font-geist-mono)] text-gray-300">
        <code>{`# Search "Turbo Language" in the VS Code Extensions panel
# Or install from the command line:
code --install-extension zvndev.turbo-lang`}</code>
      </pre>

      <div data-docs-search-skip className="flex gap-4 mt-10">
        <Link
          href="/docs/hello-world"
          className="inline-flex items-center gap-2 bg-[#00ff88] text-[#0a0a0a] font-semibold px-6 py-3 rounded-lg hover:bg-[#00cc6a] transition-colors"
        >
          Next: Hello World
          <span>&#8594;</span>
        </Link>
      </div>
    </article>
  );
}

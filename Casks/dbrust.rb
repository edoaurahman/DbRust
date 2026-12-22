# brew install --cask edoaurahman/dbrust/dbrust
#   (after: brew tap edoaurahman/dbrust https://github.com/edoaurahman/DbRust)
# version + sha256 are bumped on each release (sha256 of DbRust-<ver>-macos-universal.zip).
cask "dbrust" do
  version "0.1.8"
  sha256 :no_check

  url "https://github.com/edoaurahman/DbRust/releases/download/v#{version}/DbRust-#{version}-macos-universal.zip"
  name "DbRust"
  desc "Lightweight database client: PostgreSQL, SQL Server, ClickHouse, Redis, MongoDB, SQLite"
  homepage "https://github.com/edoaurahman/DbRust"

  depends_on macos: ">= :big_sur"

  app "DbRust.app"

  # Not notarized: drop the quarantine flag so Gatekeeper lets the ad-hoc signed app open.
  postflight do
    system_command "/usr/bin/xattr", args: ["-dr", "com.apple.quarantine", "#{appdir}/DbRust.app"]
  end

  zap trash: "~/Library/Application Support/DbRust"
end

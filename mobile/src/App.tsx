import { getVersion } from "@tauri-apps/api/app";
import { useEffect, useState } from "react";
import logo from "../../assets/brand/logo.svg";

/** The placeholder shown until the app has screens (PRD #3113). */
export function App() {
  const [version, setVersion] = useState<string>();

  useEffect(() => {
    getVersion().then(
      (value) => setVersion(`Version ${value}`),
      // In a browser (`pnpm dev`) there is no app to ask.
      () => setVersion("Version unknown"),
    );
  }, []);

  return (
    <main>
      <img src={logo} alt="" width={128} height={128} />
      <h1>DOT Deck</h1>
      <p>{version}</p>
    </main>
  );
}

import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { App } from "./App";

afterEach(() => {
  cleanup();
  clearMocks();
});

it("shows the logo, the name and the version the app was built with", async () => {
  mockIPC((command) => (command === "plugin:app|version" ? "1.2.3" : undefined));
  const { container } = render(<App />);
  expect(await screen.findByText("Version 1.2.3")).toBeTruthy();
  expect(screen.getByRole("heading", { name: "DOT Deck" })).toBeTruthy();
  expect(container.querySelector("img")?.getAttribute("src")).toBeTruthy();
});

it("says that the version is unknown when no app answers", async () => {
  mockIPC(() => {
    throw new Error("no app");
  });
  render(<App />);
  expect(await screen.findByText("Version unknown")).toBeTruthy();
});

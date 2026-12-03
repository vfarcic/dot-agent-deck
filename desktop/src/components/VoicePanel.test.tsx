import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { INTENT_DISCLOSURE, INTENT_DISCLOSURE_QUESTION, INTENT_DISCLOSURE_SHARED, INTENT_DISCLOSURE_WITHHELD, LABEL_SHARING_HINT, READING_DISCLOSURE, VoicePanel } from "./VoicePanel";
import {
  DEFAULT_DESKTOP_SETTINGS,
  DEFAULT_VOICE_SETTINGS,
  VOICE_ACTIVATION_MODES,
  VOICE_INTENT_BACKENDS,
  VOICE_STAGE_PRESETS,
  VOICE_TRANSCRIPTION_BACKENDS,
  MAX_TOKEN_CEILING,
  MIN_TOKEN_CEILING,
  type DesktopSettingsDto,
  type SecretStatusDto,
} from "../lib/bridge";
import { SettingsBridgeProvider, type SettingsBridge } from "../lib/settingsBridge";
import type { RuntimeMode } from "../types";

/** A credential-shaped value, so a leak is searchable rather than plausible. */
const KEY = "sk-not-a-real-key-0123456789";

/** What each key row is called now that the label names the provider. */
const COMMANDS_KEY = "Commands key for api.anthropic.com";
const SPEECH_KEY = "Speech key for api.openai.com";
/** What the Commands row is called on the defaults, which are OpenAI's. */
const DEFAULT_COMMANDS_KEY = "Commands key for api.openai.com";

function renderPanel(
  overrides: Partial<DesktopSettingsDto> = {},
  options: {
    mode?: RuntimeMode;
    saveError?: string;
    bridge?: Partial<SettingsBridge>;
  } = {},
) {
  const onSave = vi.fn();
  const secretStatus = vi.fn(async (): Promise<SecretStatusDto> => ({ stored: false }));
  const storeSecret = vi.fn(async (): Promise<SecretStatusDto> => ({ stored: true }));
  const forgetSecret = vi.fn(async (): Promise<SecretStatusDto> => ({ stored: false }));
  const bridge: SettingsBridge = {
    testEndpoint: vi.fn(),
    secretStatus,
    storeSecret,
    forgetSecret,
    ...options.bridge,
  } as SettingsBridge;

  render(
    <SettingsBridgeProvider value={bridge}>
      <VoicePanel
        settings={{ ...DEFAULT_DESKTOP_SETTINGS, ...overrides }}
        onSave={onSave}
        saveError={options.saveError}
        mode={options.mode ?? "live"}
      />
    </SettingsBridgeProvider>,
  );
  return { onSave, bridge };
}

/** A document whose command backend is the one that needs a key. */
const KEYED = {
  voice: { ...DEFAULT_VOICE_SETTINGS, intent: VOICE_STAGE_PRESETS.intent.anthropic },
};

/** A document where BOTH stages need a key. */
const BOTH_KEYED = {
  voice: {
    activation: "toggle",
    intent: VOICE_STAGE_PRESETS.intent.anthropic,
    transcription: { ...VOICE_STAGE_PRESETS.transcription.remote, language: "en" },
    labels: "shared",
    speech: "auto",
    read_aloud: { route: "auto", model: null, voice: null },
    reading: "off",
    reading_notice: "pending",
  },
};

describe("VoicePanel", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  it("renders every choice the app actually ships an adapter for", () => {
    renderPanel();
    expect(screen.getByLabelText("Speech")).toHaveValue("local");
    expect(screen.getByLabelText("Commands")).toHaveValue("openai_compatible");
    // The lists are the closed sets, so a token the Rust side would fold away
    // cannot be offered here.
    expect(screen.getByLabelText("Speech").querySelectorAll("option")).toHaveLength(
      VOICE_TRANSCRIPTION_BACKENDS.length,
    );
    expect(screen.getByLabelText("Commands").querySelectorAll("option")).toHaveLength(
      VOICE_INTENT_BACKENDS.length,
    );
  });

  /**
   * The owner's reason for making these selectable at all: a user cannot know
   * which key to paste while the option is called *Remote service*. Every keyed
   * option names its provider, and every keyless one says it needs no key.
   */
  it("names the provider on every option, and says which ones need a key", () => {
    renderPanel();
    expect(screen.getByRole("option", { name: /OpenAI — needs an OpenAI API key/ })).toBeInTheDocument();
    expect(screen.getByRole("option", { name: /Anthropic API — needs an Anthropic API key/ })).toBeInTheDocument();
    expect(screen.getByRole("option", { name: /OpenAI-compatible API — needs that provider's API key/ })).toBeInTheDocument();
    expect(screen.getByRole("option", { name: /On this machine — speech container, no key/ })).toBeInTheDocument();
  });

  /**
   * The Activation row is GONE (PRD #802's provider work). It stated one mode
   * nobody could change, which reads as a control and answers nothing. The
   * stored field stays for D4 — which is what `VOICE_ACTIVATION_MODES` is still
   * here for — and a save still round-trips it.
   */
  it("renders no Activation row while there is one mode to state", () => {
    renderPanel();
    expect(screen.queryByTestId("voice-activation")).not.toBeInTheDocument();
    expect(screen.queryByText(/Press to start, press to stop/)).not.toBeInTheDocument();
    expect(screen.queryByText("Activation")).not.toBeInTheDocument();
    // The list D4 will render a select from, still exported and still one long.
    expect(VOICE_ACTIVATION_MODES).toEqual(["toggle"]);
  });

  it("round-trips the stored activation mode even though nothing renders it", () => {
    const { onSave } = renderPanel({
      voice: { ...DEFAULT_VOICE_SETTINGS, activation: "hold-to-talk" },
    });
    // Driven from Speech, which is one of two backend rows that would now do:
    // Commands ships two backends since PRD #802's provider work, so changing
    // either fires a save. It shipped one when this row was chosen.
    fireEvent.change(screen.getByLabelText("Speech"), { target: { value: "remote" } });
    expect(onSave).toHaveBeenCalledWith(
      expect.objectContaining({
        voice: expect.objectContaining({ activation: "hold-to-talk" }),
      }),
    );
  });

  /**
   * An absent `[voice]` section is *unspecified*, not empty — every document on
   * disk today has none — so the panel materialises this build's defaults for
   * display without the document having said anything.
   */
  it("shows this build's defaults for a document with no voice section", () => {
    renderPanel({ voice: undefined });
    expect(screen.getByLabelText("Speech")).toHaveValue(DEFAULT_VOICE_SETTINGS.transcription.backend);
    expect(screen.getByLabelText("Commands")).toHaveValue(DEFAULT_VOICE_SETTINGS.intent.backend);
    // The keyless default has a prerequisite, and the panel names the command
    // that satisfies it rather than leaving it to the first failed utterance.
    expect(screen.getByTestId("voice-speech-local")).toBeVisible();
    expect(screen.getByTestId("voice-speech-local")).toHaveTextContent(
      "docker run -d -p 18000:8000 ghcr.io/speaches-ai/speaches:0.9.0-rc.3-cpu",
    );
  });

  /**
   * The hint's port comes from the endpoint the user actually configured, the
   * way `voice::transcribe::unreachable_detail` does Rust-side. Two sentences a
   * user can meet in one session must not disagree about which port to publish.
   */
  it("names the port the configured endpoint uses, not the preset's", () => {
    renderPanel({
      voice: {
        ...DEFAULT_VOICE_SETTINGS,
        transcription: { backend: "local", endpoint: "http://127.0.0.1:9123/v1/audio/transcriptions", model: "Systran/faster-whisper-tiny.en", language: "en" },
      },
    });
    expect(screen.getByTestId("voice-speech-local")).toHaveTextContent("-p 9123:8000");
  });

  /**
   * The panel's only channel for a choice is `onSave`, and it must send the
   * WHOLE document — a panel that sent just its own section would drop every
   * section this build's UI has not loaded, which is the guarantee
   * `settingsContract.ts` states.
   */
  it("saves the whole document with only its own section replaced", () => {
    const { onSave } = renderPanel({ appearance: { mode: "dark" } });
    fireEvent.change(screen.getByLabelText("Speech"), { target: { value: "remote" } });
    expect(onSave).toHaveBeenCalledWith({
      ...DEFAULT_DESKTOP_SETTINGS,
      appearance: { mode: "dark" },
      voice: { ...DEFAULT_VOICE_SETTINGS, transcription: { ...VOICE_STAGE_PRESETS.transcription.remote, language: "en" } },
    });
  });

  it("writes a full section on the first change, so an absent one becomes specified", () => {
    const { onSave } = renderPanel({ voice: undefined });
    fireEvent.change(screen.getByLabelText("Speech"), { target: { value: "remote" } });
    expect(onSave).toHaveBeenCalledWith(
      expect.objectContaining({
        voice: {
          activation: "toggle",
          intent: VOICE_STAGE_PRESETS.intent.openai_compatible,
          transcription: { ...VOICE_STAGE_PRESETS.transcription.remote, language: "en" },
          labels: "shared",
          speech: "auto",
          read_aloud: { route: "auto", model: null, voice: null },
          reading: "off",
          reading_notice: "pending",
        },
      }),
    );
  });

  /**
   * PRD #1223, audit finding A1: the panel says what each command sends to
   * the Commands endpoint, and the Send on-screen names row (PRD #1497 R3-3)
   * decides whether the names on screen are part of it. Since R3-1 each text
   * is one short sentence; the full detail is the docs page's, guarded below.
   */
  /** Scenario: Settings → Voice says in one sentence what each command sends and in another whether the names on screen go too; the row is called Send on-screen names, On by default with its hint under it, and choosing Off saves `labels = "withheld"`. */
  it("says what each command sends, and changes the sentence with the Send on-screen names row", () => {
    const { onSave } = renderPanel({ voice: undefined });
    const disclosure = screen.getByTestId("voice-intent-disclosure");
    expect(disclosure).toHaveTextContent(INTENT_DISCLOSURE);
    expect(disclosure).toHaveTextContent(INTENT_DISCLOSURE_SHARED);
    expect(INTENT_DISCLOSURE).toBe("Each command not decided on this computer sends what you said and this app's command list to the Commands service.");
    expect(INTENT_DISCLOSURE_SHARED).toBe("It also sends the names on screen: agents, daemons, directories, modes and orchestrations.");
    // PRD #1631: a pending question goes with what is said, names sent or
    // not, and for a permission prompt it carries the command — a tool's
    // arguments.
    expect(disclosure).toHaveTextContent(INTENT_DISCLOSURE_QUESTION);
    expect(INTENT_DISCLOSURE_QUESTION).toBe("While the agent on screen waits on a question, what you say is sent with that question, usually including the command the agent wants to run, whether the names on screen are sent or not.");
    for (const sentence of [INTENT_DISCLOSURE, INTENT_DISCLOSURE_SHARED, INTENT_DISCLOSURE_WITHHELD, INTENT_DISCLOSURE_QUESTION, READING_DISCLOSURE]) {
      expect(sentence.match(/[.!?](\s|$)/g), sentence).toHaveLength(1);
    }
    const names = screen.getByRole("radiogroup", { name: "Send on-screen names" });
    expect(within(names).getByLabelText("On")).toBeChecked();
    expect(screen.getByTestId("voice-labels-hint")).toHaveTextContent(LABEL_SHARING_HINT);
    expect(LABEL_SHARING_HINT).toBe("Lets commands like \u201copen the tester\u201d find the agent, daemon or folder you name. Off keeps those names on this computer, and commands that need one are refused.");

    fireEvent.click(within(names).getByLabelText("Off"));
    expect(onSave).toHaveBeenCalledWith(
      expect.objectContaining({ voice: { ...DEFAULT_VOICE_SETTINGS, labels: "withheld" } }),
    );
  });

  /** Scenario: with Send on-screen names Off, the panel says none of the names on screen are sent, beside what every command still sends, and the row shows Off. */
  it("says what Send on-screen names Off leaves out", () => {
    renderPanel({ voice: { ...DEFAULT_VOICE_SETTINGS, labels: "withheld" } });
    const disclosure = screen.getByTestId("voice-intent-disclosure");
    expect(disclosure).toHaveTextContent(INTENT_DISCLOSURE_WITHHELD);
    expect(disclosure).not.toHaveTextContent(INTENT_DISCLOSURE_SHARED);
    // It withholds the names, not the request: the always-sent part stays.
    expect(disclosure).toHaveTextContent(INTENT_DISCLOSURE);
    expect(INTENT_DISCLOSURE_WITHHELD).toBe("It sends none of the names on screen.");
    expect(disclosure).toHaveTextContent(INTENT_DISCLOSURE_QUESTION);
    expect(within(screen.getByRole("radiogroup", { name: "Send on-screen names" })).getByLabelText("Off")).toBeChecked();
  });

  /**
   * PRD #1497 R3-1 moved the detail the panel's long texts carried to
   * `docs/desktop/voice.md`. Each fact they stated is checked here against the
   * page, so shortening the panel did not quietly drop it — PRD #1223's
   * closing audits F3, G2 and H2 and PRD #1497's audit A-B2 among them.
   */
  /** Scenario: the Voice docs page still says, field by field, what each command and each finished turn sends where, now that the panel says it in one sentence. */
  it("keeps the full detail of what is sent on the docs page", () => {
    const page = readFileSync(resolve("../docs/desktop/voice.md"), "utf8");
    const sent = page.slice(page.indexOf("## What is sent where"), page.indexOf("## When it does not work"));
    for (const fact of [
      // What every command sends (closing audit F3).
      "the words it heard, the app's fixed instructions and answer format, the model name and token limit",
      "each command's id, description, parameter names and kinds, whether it can run on the current screen, and the hint shown when it cannot",
      "When the endpoint is not on this machine, the request also carries your Commands API key",
      // What is decided on this machine.
      "**Decided on this machine, sending nothing:**",
      "\"type on\" and \"type off\" themselves",
      "While [typing mode](#typing-mode) is on, nothing you say is sent to the Commands service at all",
      "a number, a listed name or a way of cancelling it",
      // What On adds (issue #1426, #1495), and the provenance scope (H2).
      "for a remote daemon with no name its ssh user, host and any non-default port instead",
      "up to 200 directory names",
      "the name of its directory (with the directory above it when two agents' directories share a name)",
      "The app adds no full filesystem path, id, prompt text or tool argument of its own, but a name is whatever it was set to, and can itself be a path.",
      // Words go either way (G2), and what Off costs.
      "Your words are sent as heard either way",
      "commands that need an agent, daemon, directory, mode, agent type or orchestration are refused",
      // Reading (D4, audit A-B2).
      "that agent's final reply for the turn",
      "Permission prompts, errors and usage limits are spoken without asking the model.",
      "every sentence the app speaks, including summaries, permission prompts with up to 120 characters of what the agent wants to do, and error announcements",
      "With the computer's voice, those sentences stay on this computer.",
    ]) {
      expect(sent, fact).toContain(fact);
    }
  });

  /**
   * An endpoint belongs to the backend it names. Leaving the loopback URL in
   * place after a switch to a hosted service is a setting that cannot work and
   * does not say so, so the switch brings its own coordinates.
   */
  it("rewrites the stage's endpoint and model when the backend changes", () => {
    const { onSave } = renderPanel();
    fireEvent.change(screen.getByLabelText("Speech"), { target: { value: "remote" } });
    expect(onSave.mock.calls[0][0].voice.transcription).toEqual({
      backend: "remote",
      endpoint: "https://api.openai.com/v1/audio/transcriptions",
      model: "gpt-transcribe",
      language: "en",
    });
  });

  /**
   * Issue #1458: the Language row saves the chosen code into the speech
   * stage and nothing else, offers Auto-detect, and starts on English.
   */
  it("saves the speech language the user picks, English by default", () => {
    const { onSave } = renderPanel();
    const select = screen.getByLabelText("Language");
    expect(select).toHaveValue("en");
    expect(within(select).getByRole("option", { name: "Auto-detect" })).toHaveValue("auto");
    expect(within(select).getByRole("option", { name: "Serbian" })).toHaveValue("sr");
    // English is the default and costs nothing, so it says nothing.
    expect(screen.queryByTestId("voice-language-hint")).not.toBeInTheDocument();

    fireEvent.change(select, { target: { value: "sr" } });
    expect(onSave.mock.calls[0][0].voice.transcription).toEqual({
      ...VOICE_STAGE_PRESETS.transcription.local,
      language: "sr",
    });
    expect(onSave.mock.calls[0][0].voice.intent).toEqual(DEFAULT_VOICE_SETTINGS.intent);
  });

  /**
   * The language is the speaker's, not the service's, so switching the Speech
   * backend brings the backend's endpoint and model and keeps the language.
   */
  it("keeps the speech language when the backend changes", () => {
    const { onSave } = renderPanel({
      voice: { ...DEFAULT_VOICE_SETTINGS, transcription: { ...VOICE_STAGE_PRESETS.transcription.local, language: "de" } },
    });
    fireEvent.change(screen.getByLabelText("Speech"), { target: { value: "remote" } });
    expect(onSave.mock.calls[0][0].voice.transcription).toEqual({
      ...VOICE_STAGE_PRESETS.transcription.remote,
      language: "de",
    });
  });

  /**
   * Another language than English costs commands, which are English, and the
   * local default model is an English-only `.en` build, which cannot do what
   * was chosen — the row says both, and drops the model half for a
   * multilingual model.
   */
  it("says what another language costs, and when the model is English-only", () => {
    renderPanel({
      voice: { ...DEFAULT_VOICE_SETTINGS, transcription: { ...VOICE_STAGE_PRESETS.transcription.local, language: "sr" } },
    });
    const hint = screen.getByTestId("voice-language-hint");
    expect(hint).toHaveTextContent("Commands are English, so with Serbian they may be misheard.");
    expect(hint).toHaveTextContent("The model Systran/faster-whisper-tiny.en understands English only");
  });

  it("says what Auto-detect costs, without the model warning for a multilingual model", () => {
    renderPanel({
      voice: { ...DEFAULT_VOICE_SETTINGS, transcription: { ...VOICE_STAGE_PRESETS.transcription.remote, language: "auto" } },
    });
    const hint = screen.getByTestId("voice-language-hint");
    expect(hint).toHaveTextContent("The language is detected for each thing you say");
    expect(hint).not.toHaveTextContent("English only");
  });

  /**
   * The other half of the owner's decision: a user can point a stage at a
   * provider this build did not pick. Committed on blur, because a URL is
   * invalid for most of the time it is being typed.
   */
  it("saves a hand-typed endpoint on blur rather than on every keystroke", () => {
    const { onSave } = renderPanel();
    // By id rather than by label: both stages carry an Endpoint row now that
    // Commands is API-only, so the label alone names two fields.
    const field = document.getElementById("voice-transcription-endpoint")!;
    fireEvent.change(field, { target: { value: "http://127.0.0.1:9000/v1/audio/transcriptions" } });
    expect(onSave).not.toHaveBeenCalled();
    fireEvent.blur(field);
    expect(onSave.mock.calls[0][0].voice.transcription).toEqual({
      backend: "local",
      endpoint: "http://127.0.0.1:9000/v1/audio/transcriptions",
      model: "Systran/faster-whisper-tiny.en",
      language: "en",
    });
  });

  it("saves a hand-typed model, and abandons an edit on Escape", () => {
    const { onSave } = renderPanel();
    const model = document.getElementById("voice-transcription-model")!;
    fireEvent.change(model, { target: { value: "Systran/faster-whisper-base.en" } });
    fireEvent.keyDown(model, { key: "Enter" });
    expect(onSave.mock.calls[0][0].voice.transcription.model).toBe("Systran/faster-whisper-base.en");

    onSave.mockClear();
    fireEvent.change(model, { target: { value: "whatever" } });
    fireEvent.keyDown(model, { key: "Escape" });
    fireEvent.blur(model);
    expect(onSave).not.toHaveBeenCalled();
  });

  /**
   * **Every backend on this panel is now an endpoint and a model**, on the
   * defaults as much as on any other choice. This pinned the opposite while
   * Commands defaulted to the agent CLI, which spawned a process on this
   * machine and so had no coordinates to offer; PRD #802's provider work
   * deleted that backend and the `usesEndpoint` predicate with it. What is
   * asserted here is the same property from the other side — that the rows
   * belong to their own stage and carry that stage's value, which is what
   * hiding them made easy to get wrong.
   */
  it("offers endpoint and model for both stages on the defaults", () => {
    renderPanel();
    expect(screen.getAllByLabelText("Endpoint")).toHaveLength(2);
    expect(screen.getAllByLabelText("Model")).toHaveLength(2);
    expect(document.getElementById("voice-transcription-endpoint")).toHaveValue(
      VOICE_STAGE_PRESETS.transcription.local.endpoint,
    );
    expect(document.getElementById("voice-intent-endpoint")).toHaveValue(
      VOICE_STAGE_PRESETS.intent.openai_compatible.endpoint,
    );
  });

  /**
   * The keyless speech backend sends no credential, so its endpoint may only be
   * on this machine (`settings::KEYLESS_OFF_MACHINE`) — and the field says so,
   * rather than letting a user type a hosted URL and meet the refusal as a
   * save error.
   *
   * **The field itself stays**, which is the part worth pinning: a user who
   * publishes the speech container on another port has to be able to say so,
   * and `unreachable_detail` names *their* port in the docker command for
   * exactly that reason. The panel is not the boundary either way — a
   * hand-edited `desktop.toml` never passes through it — so this is the hint
   * telling the truth, not the rule being enforced.
   */
  it("says the keyless speech endpoint may only be on this machine, and still offers the field", () => {
    renderPanel();
    expect(document.getElementById("voice-transcription-endpoint")).toHaveValue(
      VOICE_STAGE_PRESETS.transcription.local.endpoint,
    );
    expect(screen.getByTestId("voice-transcription-endpoint-hint")).toHaveTextContent(
      /this machine only/i,
    );

    // The keyed backend reaches another host by design, so it keeps the
    // general rule.
    renderPanel({ voice: { ...DEFAULT_VOICE_SETTINGS, transcription: { ...VOICE_STAGE_PRESETS.transcription.remote, language: "en" } } });
    expect(screen.getAllByTestId("voice-transcription-endpoint-hint")[1]).toHaveTextContent(
      /https to another machine/i,
    );
  });

  it("offers endpoint and model for both stages once both are reached over HTTP", () => {
    renderPanel(BOTH_KEYED);
    expect(screen.getAllByLabelText("Endpoint")).toHaveLength(2);
    expect(screen.getAllByLabelText("Model")).toHaveLength(2);
  });

  /**
   * **One key row on the defaults, not none**, and the asymmetry is the
   * product decision rather than an oversight: Speech's default is a keyless
   * container on loopback, and neither Commands preset is keyless since the
   * agent-CLI one went — a Commands stage goes keyless only by pointing its
   * endpoint at loopback, which `needsKey` reads from the endpoint rather than
   * from the backend token. A panel that asked for two keys before the feature
   * did anything would be the thing PRD #802 set out to avoid; one is what the
   * measurements left.
   *
   * **And that one names OpenAI now**, which is the point of the default
   * moving: the same key the hosted speech backend would want, so a user going
   * hosted end to end opens one account rather than two.
   */
  it("asks for a key only where the chosen backend needs one", () => {
    renderPanel();
    expect(screen.queryByLabelText(SPEECH_KEY)).not.toBeInTheDocument();
    expect(screen.getByLabelText(DEFAULT_COMMANDS_KEY)).toBeVisible();
    expect(screen.getAllByLabelText(/ key for /)).toHaveLength(1);
  });

  /**
   * Scenario: both stages are hosted on the defaults' provider, so both key
   * rows name the same host. Each still says which stage it belongs to.
   *
   * The collision the one-key default creates: `Key for api.openai.com` twice
   * is not a label, and these are two separate keychain entries under two
   * `SecretId`s. A user pasting the same key into both is fine; a user unable
   * to tell which field they are in is not.
   */
  it("tells the two key rows apart when both stages point at one provider", () => {
    renderPanel({
      voice: {
        ...DEFAULT_VOICE_SETTINGS,
        transcription: { ...VOICE_STAGE_PRESETS.transcription.remote, language: "en" },
      },
    });
    expect(screen.getByLabelText(DEFAULT_COMMANDS_KEY)).toBeVisible();
    expect(screen.getByLabelText(SPEECH_KEY)).toBeVisible();
    expect(screen.getAllByLabelText(/ key for api\.openai\.com$/)).toHaveLength(2);
  });

  it("asks for a key per backend that authenticates with one", async () => {
    renderPanel(BOTH_KEYED);
    expect(screen.getByLabelText(COMMANDS_KEY)).toBeVisible();
    expect(screen.getByLabelText(SPEECH_KEY)).toBeVisible();
    await waitFor(() => expect(screen.getByTestId("secret-state-voice-intent")).toHaveTextContent("No key stored yet."));
  });

  /**
   * The key row is labelled from the ENDPOINT, so it keeps telling the truth
   * for a user who pointed the stage at a provider this build did not pick.
   */
  it("names the key row after wherever the stage actually points", () => {
    renderPanel({
      voice: {
        ...DEFAULT_VOICE_SETTINGS,
        intent: { ...DEFAULT_VOICE_SETTINGS.intent, backend: "openai_compatible", endpoint: "https://gateway.example.com/v1/chat/completions", model: "gpt-4.1-mini" },
      },
    });
    expect(screen.getByLabelText("Commands key for gateway.example.com")).toBeVisible();
    expect(screen.queryByLabelText(COMMANDS_KEY)).not.toBeInTheDocument();
  });

  /**
   * **A loopback command endpoint asks for no key**, because Rust will not read
   * one: `RemoteResolver::run` skips the keychain entirely for a loopback
   * address, so a key row there would collect a credential nothing reads. It is
   * the same rule Speech has from the other side — there the keyless choice is
   * a backend token and the document refuses to pair it with an off-machine
   * endpoint.
   *
   * PRD #802 ships no preset pointing here and recommends it nowhere: local
   * intent was measured twice against the phrase fixtures and was not good
   * enough. The panel telling the truth about a URL the user typed is a
   * different thing from offering it.
   */
  it("asks for no command key when the endpoint is on this machine", () => {
    renderPanel({
      voice: {
        ...DEFAULT_VOICE_SETTINGS,
        intent: { ...DEFAULT_VOICE_SETTINGS.intent, backend: "openai_compatible", endpoint: "http://127.0.0.1:8080/v1/chat/completions", model: "local-model" },
      },
    });
    expect(screen.queryByLabelText(/ key for /)).not.toBeInTheDocument();

    // And an endpoint this build cannot parse still offers the row, rather
    // than hiding it over a URL nobody has agreed about yet.
    renderPanel({
      voice: {
        ...DEFAULT_VOICE_SETTINGS,
        intent: { ...DEFAULT_VOICE_SETTINGS.intent, backend: "openai_compatible", endpoint: "not a url", model: "gpt-4.1-mini" },
      },
    });
    expect(screen.getAllByLabelText(/ key for /)).toHaveLength(1);
  });

  /**
   * **The rule this panel exists under**: PRD #803 forbids a secret in
   * `desktop.toml` and in `localStorage`, and the settings document is written
   * to both. So the key must reach the bridge and nothing else — not `onSave`,
   * not storage, not the rendered document.
   */
  it("sends a typed key to the credential store and puts it nowhere else", async () => {
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    const { onSave, bridge } = renderPanel(KEYED);

    fireEvent.change(screen.getByLabelText(COMMANDS_KEY), { target: { value: KEY } });
    fireEvent.click(screen.getByTestId("save-voice-intent"));

    await waitFor(() => expect(bridge.storeSecret).toHaveBeenCalledWith("voice-intent", KEY));
    // The document never carries it: not through a save, and not as a field.
    expect(onSave).not.toHaveBeenCalled();
    // Nor does storage, by any key — the fixture bridge writes the document to
    // `localStorage` verbatim, so a key on the document would land there.
    for (const call of setItem.mock.calls) {
      expect(String(call[1])).not.toContain(KEY);
    }
    expect(JSON.stringify(window.localStorage)).not.toContain(KEY);
    // And it is cleared from the field once stored, because nothing reads it
    // back — the panel says a key is stored rather than showing one.
    await waitFor(() => expect(screen.getByLabelText(COMMANDS_KEY)).toHaveValue(""));
    setItem.mockRestore();
  });

  /**
   * The endpoint and model fields are the new way a value could reach
   * `localStorage`, so the same rule is asserted over them: typing a
   * credential-shaped string into one and committing it must be the user's own
   * doing and nothing the panel invents — and no key row's value ever joins it.
   */
  it("puts no key value in localStorage even while both key rows are on screen", async () => {
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    renderPanel(BOTH_KEYED);

    fireEvent.change(screen.getByLabelText(COMMANDS_KEY), { target: { value: KEY } });
    fireEvent.change(screen.getByLabelText(SPEECH_KEY), { target: { value: `${KEY}-speech` } });
    // A commit on the endpoint field, which is the one control here that DOES
    // reach the document — it must carry the endpoint and nothing beside it.
    fireEvent.blur(screen.getAllByLabelText("Endpoint")[0]);

    for (const call of setItem.mock.calls) {
      expect(String(call[1])).not.toContain(KEY);
    }
    expect(JSON.stringify(window.localStorage)).not.toContain(KEY);
    // What a key row's field holds is deliberately NOT asserted here: it has to
    // hold what the user typed for a save to be possible at all. The rule is
    // about where it goes next, which is the keychain and nowhere else.
    setItem.mockRestore();
  });

  it("never renders the stored value, only that there is one", async () => {
    renderPanel(KEYED, {
      bridge: { secretStatus: vi.fn(async () => ({ stored: true })) },
    });
    await waitFor(() =>
      expect(screen.getByTestId("secret-state-voice-intent")).toHaveTextContent(
        "A key is stored in your OS keychain.",
      ),
    );
    // A password field, so it is not on screen and a screenshot of the panel
    // does not carry what is being typed.
    expect(screen.getByLabelText(COMMANDS_KEY)).toHaveAttribute("type", "password");
    expect(screen.getByLabelText(COMMANDS_KEY)).toHaveValue("");
    expect(document.body.textContent ?? "").not.toContain(KEY);
  });

  /**
   * The outcome PRD #802 M4 is written against: *a user who thinks their key is
   * stored and finds voice broken tomorrow.* A rejected store shows its own
   * sentence, keeps what was typed so a retry costs nothing, and never claims a
   * key is stored.
   */
  it("shows a failed save as a failure and keeps what was typed", async () => {
    const sentence =
      "This machine has no OS credential store available, so the key was not saved.";
    renderPanel(KEYED, {
      bridge: { storeSecret: vi.fn(async () => { throw new Error(sentence); }) },
    });

    fireEvent.change(screen.getByLabelText(COMMANDS_KEY), { target: { value: KEY } });
    fireEvent.click(screen.getByTestId("save-voice-intent"));

    await waitFor(() =>
      expect(screen.getByTestId("secret-problem-voice-intent")).toHaveTextContent(sentence),
    );
    expect(screen.getByLabelText(COMMANDS_KEY)).toHaveValue(KEY);
    expect(screen.queryByTestId("secret-state-voice-intent")).not.toBeInTheDocument();
  });

  /**
   * "I could not find out" is not "nothing is stored", and rendering it as one
   * would invite the user to type their key again into a store that cannot hold
   * it.
   */
  it("reports an unreachable credential store rather than saying no key is stored", async () => {
    const sentence = "Your OS credential store refused access, so the stored key could not be read.";
    renderPanel(KEYED, {
      bridge: { secretStatus: vi.fn(async () => ({ stored: false, problem: sentence })) },
    });
    await waitFor(() =>
      expect(screen.getByTestId("secret-problem-voice-intent")).toHaveTextContent(sentence),
    );
    expect(screen.queryByTestId("secret-state-voice-intent")).not.toBeInTheDocument();
  });

  it("offers Forget only once a key is stored, and asks the store to remove it", async () => {
    const forgetSecret = vi.fn(async () => ({ stored: false }));
    renderPanel(KEYED, {
      bridge: { secretStatus: vi.fn(async () => ({ stored: true })), forgetSecret },
    });
    await waitFor(() => expect(screen.getByTestId("forget-voice-intent")).toBeVisible());
    fireEvent.click(screen.getByTestId("forget-voice-intent"));
    await waitFor(() => expect(forgetSecret).toHaveBeenCalledWith("voice-intent"));
  });

  /**
   * **Commands only.** A transcription is as long as the audio was, so a
   * ceiling on the Speech stage would bound nothing the user chose — and the
   * Rust `TranscriptionSettings` has no field to receive one, so a row there
   * would write a key that is dropped.
   */
  it("offers the answer ceiling on Commands and on nothing else", () => {
    renderPanel();
    expect(screen.getByLabelText("Max tokens")).toHaveValue(String(DEFAULT_VOICE_SETTINGS.intent.max_tokens));
    expect(screen.getAllByLabelText("Max tokens")).toHaveLength(1);
    // The hint is where the user is told it costs nothing unless it is used,
    // which is the fact that makes a generous default defensible.
    expect(screen.getByTestId("voice-intent-max-tokens-hint"))
      .toHaveTextContent("A ceiling, not a reservation");
  });

  /**
   * Committed on blur and on Enter, like the two text rows, and restored on
   * anything the bounds refuse. Rust would reject an out-of-range value at the
   * document seam and cost the WHOLE `[voice]` section, so declining to send
   * one is cheaper than showing the user that error.
   */
  it("commits a ceiling inside the bounds and restores one outside them", () => {
    const { onSave } = renderPanel();
    const field = screen.getByLabelText("Max tokens");

    fireEvent.change(field, { target: { value: "8192" } });
    fireEvent.blur(field);
    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSave.mock.calls[0][0].voice.intent.max_tokens).toBe(8192);

    for (const refused of [
      String(MIN_TOKEN_CEILING - 1),
      String(MAX_TOKEN_CEILING + 1),
      "0",
      "-1",
      "4096.5",
      "lots",
      "",
    ]) {
      fireEvent.change(field, { target: { value: refused } });
      fireEvent.blur(field);
      expect(onSave, `${refused} was committed`).toHaveBeenCalledTimes(1);
      expect(field).toHaveValue(String(DEFAULT_VOICE_SETTINGS.intent.max_tokens));
    }

    // Enter commits the same way, and Escape puts the stored value back.
    fireEvent.change(field, { target: { value: String(MAX_TOKEN_CEILING) } });
    fireEvent.keyDown(field, { key: "Enter" });
    expect(onSave.mock.calls[1][0].voice.intent.max_tokens).toBe(MAX_TOKEN_CEILING);
    fireEvent.change(field, { target: { value: "999" } });
    fireEvent.keyDown(field, { key: "Escape" });
    expect(field).toHaveValue(String(DEFAULT_VOICE_SETTINGS.intent.max_tokens));
  });

  /*
   * Rendered verbatim, because `saveError` also carries "your settings file
   * cannot be read" (issue #1072) and must not acquire a "saving it failed"
   * preamble it has not earned.
   */
  it("renders a save error as the complete sentence it is", () => {
    renderPanel({}, { saveError: "Settings could not be saved." });
    expect(screen.getByRole("alert")).toHaveTextContent("Settings could not be saved.");
  });
});

describe("VoicePanel reading settings (PRD #1497 D4, D9)", () => {
  /** Scenario (decision 1 of 2026-10-09): the switch is named Reading, Off by default, with one sentence beside it saying what it sends where, and choosing On saves `reading = "on"` and nothing else. */
  it("offers the Reading switch, off by default, with what it does and sends", () => {
    const { onSave } = renderPanel();
    const group = screen.getByRole("radiogroup", { name: "Reading" });
    expect(within(group).getByRole("radio", { name: "Off" })).toBeChecked();
    expect(screen.getByTestId("voice-reading-disclosure")).toHaveTextContent(READING_DISCLOSURE);
    // PRD #1497 R3-1: one sentence saying what goes where; the docs page has
    // the rest (guarded above).
    expect(READING_DISCLOSURE).toBe("A finished turn's reply is sent to the Commands service to be summarised; with the provider's voice, the sentences the app speaks go to its speech service.");
    fireEvent.click(within(group).getByRole("radio", { name: "On" }));
    expect(onSave).toHaveBeenCalledWith(expect.objectContaining({ voice: { ...DEFAULT_VOICE_SETTINGS, reading: "on" } }));
  });

  /** Scenario: the Speech source picker offers Auto, Provider and System with Auto chosen, and choosing System saves `speech = "system"`. */
  it("offers the speech source picker", () => {
    const { onSave } = renderPanel();
    const group = screen.getByRole("radiogroup", { name: "Speech source" });
    expect(within(group).getAllByRole("radio").map((radio) => (radio as HTMLInputElement).value)).toEqual(["auto", "provider", "system"]);
    expect(within(group).getByRole("radio", { name: "Auto" })).toBeChecked();
    fireEvent.click(within(group).getByRole("radio", { name: "System" }));
    expect(onSave).toHaveBeenCalledWith(expect.objectContaining({ voice: { ...DEFAULT_VOICE_SETTINGS, speech: "system" } }));
  });

  /**
   * Scenario (issue #2538): on the OpenAI defaults the panel shows a
   * Read-aloud route select on Auto and empty Read-aloud model and voice
   * fields naming `gpt-audio-1.5` and `alloy`. Choosing Speech endpoint, typing
   * a model and a voice, and then emptying the model each save
   * `[voice.read_aloud]`, the emptied model as `null` (the default).
   */
  it("offers the read-aloud route, model and voice, empty meaning the default", () => {
    const { onSave } = renderPanel();
    const route = screen.getByLabelText("Read-aloud route");
    expect(route).toHaveValue("auto");
    expect(Array.from((route as HTMLSelectElement).options).map((option) => option.value))
      .toEqual(["auto", "chat_audio", "audio_speech"]);
    const model = screen.getByLabelText("Read-aloud model");
    const voice = screen.getByLabelText("Read-aloud voice");
    expect(model).toHaveValue("");
    expect(model).toHaveAttribute("placeholder", "gpt-audio-1.5");
    expect(screen.getByTestId("voice-read-aloud-model-hint")).toHaveTextContent("Empty uses gpt-audio-1.5.");
    expect(voice).toHaveAttribute("placeholder", "alloy");

    fireEvent.change(route, { target: { value: "audio_speech" } });
    expect(onSave).toHaveBeenLastCalledWith(expect.objectContaining({
      voice: { ...DEFAULT_VOICE_SETTINGS, read_aloud: { route: "audio_speech", model: null, voice: null } },
    }));

    fireEvent.change(model, { target: { value: "  gpt-audio  " } });
    fireEvent.blur(model);
    expect(onSave).toHaveBeenLastCalledWith(expect.objectContaining({
      voice: { ...DEFAULT_VOICE_SETTINGS, read_aloud: { route: "auto", model: "gpt-audio", voice: null } },
    }));
    fireEvent.change(voice, { target: { value: "marin" } });
    fireEvent.keyDown(voice, { key: "Enter" });
    expect(onSave).toHaveBeenLastCalledWith(expect.objectContaining({
      voice: { ...DEFAULT_VOICE_SETTINGS, read_aloud: { route: "auto", model: null, voice: "marin" } },
    }));
  });

  /**
   * Scenario (PR #2583's review): a retired model typed at OpenAI, `tts-1`, is
   * shown while the save is in flight and the settings hold it, and the field
   * empties when the saved settings come back with it read as the default
   * (`null`), so it never shows a model the app is not using.
   */
  it("empties the read-aloud model when the saved settings read it as the default", () => {
    const settingsWith = (model: string | null): DesktopSettingsDto => ({
      ...DEFAULT_DESKTOP_SETTINGS,
      voice: { ...DEFAULT_VOICE_SETTINGS, read_aloud: { route: "auto", model, voice: null } },
    });
    const onSave = vi.fn();
    const panel = (settings: DesktopSettingsDto) => (
      <VoicePanel settings={settings} onSave={onSave} mode="live" />
    );
    const { rerender } = render(panel(settingsWith(null)));
    const model = screen.getByLabelText("Read-aloud model");
    fireEvent.change(model, { target: { value: "tts-1" } });
    fireEvent.blur(model);
    rerender(panel(settingsWith("tts-1")));
    expect(model).toHaveValue("tts-1");
    rerender(panel(settingsWith(null)));
    expect(model).toHaveValue("");
  });

  /** Scenario (issue #2538): emptying a model the user set saves `null`, so the route's default is used again. */
  it("saves an emptied read-aloud model as the default", () => {
    const { onSave } = renderPanel({
      voice: { ...DEFAULT_VOICE_SETTINGS, read_aloud: { route: "auto", model: "gpt-audio", voice: "marin" } },
    });
    const model = screen.getByLabelText("Read-aloud model");
    expect(model).toHaveValue("gpt-audio");
    fireEvent.change(model, { target: { value: "" } });
    fireEvent.blur(model);
    expect(onSave).toHaveBeenCalledWith(expect.objectContaining({
      voice: { ...DEFAULT_VOICE_SETTINGS, read_aloud: { route: "auto", model: null, voice: "marin" } },
    }));
  });

  /**
   * Scenario (issue #2538): at a server that is not OpenAI's, Auto asks the
   * speech endpoint, so an empty model names `gpt-4o-mini-tts`; overridden to
   * Chat audio it names `gpt-audio-1.5`. Anthropic's Commands connection has
   * no voice, so the rows are not shown.
   */
  it("names the read-aloud default for the route the address and override pick", () => {
    const local = { ...VOICE_STAGE_PRESETS.intent.openai_compatible, endpoint: "http://127.0.0.1:8880/v1/chat/completions" };
    renderPanel({ voice: { ...DEFAULT_VOICE_SETTINGS, intent: local } });
    expect(screen.getByLabelText("Read-aloud model")).toHaveAttribute("placeholder", "gpt-4o-mini-tts");
    expect(screen.getByTestId("voice-read-aloud-route-hint")).toHaveTextContent(/speech endpoint at any other server/);
    document.body.innerHTML = "";

    renderPanel({
      voice: { ...DEFAULT_VOICE_SETTINGS, intent: local, read_aloud: { route: "chat_audio", model: null, voice: null } },
    });
    expect(screen.getByLabelText("Read-aloud model")).toHaveAttribute("placeholder", "gpt-audio-1.5");
    document.body.innerHTML = "";

    renderPanel(KEYED);
    expect(screen.queryByLabelText("Read-aloud route")).toBeNull();
    expect(screen.queryByLabelText("Read-aloud model")).toBeNull();
  });
});

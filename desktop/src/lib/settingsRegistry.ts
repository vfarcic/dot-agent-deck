/**
 * The settings section registry (PRD #803).
 *
 * This is the one file a feature edits to acquire a section, and it lives here
 * rather than inside `components/SettingsSheet.tsx` so that the contract in
 * {@link ./settingsContract} is literally true: adding a section touches the
 * registry and your own component, and nothing else. While the registry sat
 * inside the sheet, every dependent had to edit a #803-owned *rendering*
 * component to register — and #741 and #802 would have collided on adjacent
 * lines of the same array.
 *
 * It holds a row per tenant and nothing speculative: #741's decks landed as one
 * row here plus `EndpointsPanel`, and #802's voice backends did the same at its
 * M4. Neither was pre-created, which is the point — pre-creating empty sections
 * would be this container growing opinions about its contents, the specific
 * failure PRD #803 exists to prevent, because a container with opinions blocks
 * the dependents it was built for.
 *
 * Below two entries the sheet drops the section column and renders the one
 * panel full width. **PRD #744's Zoom row is what brought the column back**,
 * and it arrived with no layout work on this side, which is the claim the
 * collapse was built to make good. Both directions stay pinned with stub
 * sections in `SettingsSheet.test.tsx` rather than relying on the live registry
 * having two rows, so a later PRD removing one does not silently delete the
 * coverage.
 */
import { Bell, Boxes, GitPullRequest, Mic, Palette, Server, ZoomIn } from "lucide-react";
import { AppearancePanel } from "../components/AppearancePanel";
import { EndpointsPanel } from "../components/EndpointsPanel";
import { GitHubPanel } from "../components/GitHubPanel";
import { NotificationsPanel } from "../components/NotificationsPanel";
import { SubstratePanel } from "../components/SubstratePanel";
import { VoicePanel } from "../components/VoicePanel";
import { ZoomPanel } from "../components/ZoomPanel";
import type { SettingsSection } from "./settingsContract";

/** The registry. Adding a section is one row here and one component. */
export const SETTINGS_SECTIONS: SettingsSection[] = [
  { id: "appearance", label: "Appearance", icon: Palette, component: AppearancePanel },
  // PRD #741 M7. One row and one component, which is the whole of the contract
  // this registry exists to keep true — `SettingsSheet.tsx` was not opened.
  { id: "decks", label: "Daemons", icon: Server, component: EndpointsPanel },
  // PRD #802 M4, and the tenant this registry's own doc comment named while it
  // was still hypothetical. One row and one component again, and `SettingsSheet.tsx`
  // was not opened.
  { id: "voice", label: "Voice", icon: Mic, component: VoicePanel },
  { id: "zoom", label: "Zoom", icon: ZoomIn, component: ZoomPanel },
  // Issue #2075: when to post the one notification for a question nobody has answered.
  { id: "notifications", label: "Notifications", icon: Bell, component: NotificationsPanel },
  // PRD #1401: Sign out of GitHub, for the in-app pull request browser.
  { id: "github", label: "GitHub", icon: GitPullRequest, component: GitHubPanel },
  // PRD #2662: a deck's Substrate connection, read and written through its daemon.
  { id: "substrate", label: "Substrate", icon: Boxes, component: SubstratePanel },
];

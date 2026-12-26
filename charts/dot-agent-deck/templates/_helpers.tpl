{{/*
The name of every object of the deck: its workload, its ServiceAccount and
the prefix of its ConfigMap and link Secrets. It carries the deck id, never
the release or display name, because Substrate authorises the deck's account
by namespace and name: a deck installed again under the same name is a new
identity and inherits nothing.
*/}}
{{- define "deck.fullname" -}}
dot-agent-deck-{{ .Values.deck.id }}
{{- end -}}

{{/* The labels every object carries; clients find decks by them. */}}
{{- define "deck.labels" -}}
app.kubernetes.io/name: dot-agent-deck
app.kubernetes.io/instance: {{ .Release.Name | quote }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service | quote }}
deck.devopstoolkit.ai/id: {{ .Values.deck.id | quote }}
deck.devopstoolkit.ai/name: {{ .Values.deck.name | quote }}
{{- end -}}

{{/* What selects the deck's pod. */}}
{{- define "deck.selector" -}}
app.kubernetes.io/name: dot-agent-deck
deck.devopstoolkit.ai/id: {{ .Values.deck.id | quote }}
{{- end -}}

{{/*
The default CPU as text: a string as given, a whole number of cores (which
YAML may hand over as a float) without an exponent.
*/}}
{{- define "deck.cpu" -}}
{{- $cpu := .Values.defaultSize.cpu -}}
{{- if kindIs "string" $cpu -}}{{ $cpu }}{{- else -}}{{ int64 $cpu }}{{- end -}}
{{- end -}}

{{/*
The credentials list as TOML, one inline table per row. The schema checks
each row and quotes none it refuses; it cannot compare rows, so two for the
same thing, for the same header of a host or for the same variable are refused
here, as the deck refuses them. Two custom rows may name one host when their
headers differ.
*/}}
{{- define "deck.credentials" -}}
{{- $seen := dict -}}
{{- $headers := dict -}}
{{- $vars := dict -}}
{{- $counts := dict -}}
[
{{- range .Values.credentials }}
{{- if and (hasKey $seen .for) (not (hasPrefix "custom:" .for)) }}{{ fail (printf "credentials: %s is listed twice: give it one Secret" .for) }}{{ end }}
{{- $_ := set $seen .for true }}
{{- $for := .for }}
{{- $sent := list }}
{{- $given := list }}
{{- if eq $for "anthropic" }}
{{- $sent = list "api.anthropic.com x-api-key" }}
{{- $given = list "ANTHROPIC_API_KEY" }}
{{- else if eq $for "claude-subscription" }}
{{- $sent = list "api.anthropic.com authorization" }}
{{- $given = list "CLAUDE_CODE_OAUTH_TOKEN" }}
{{- else if eq $for "openai" }}
{{- $sent = list "api.openai.com authorization" }}
{{- $given = list "CODEX_API_KEY" "OPENAI_API_KEY" }}
{{- else if hasPrefix "git:" $for }}
{{- $sent = list (printf "%s authorization" (trimPrefix "git:" $for)) }}
{{- if eq $for "git:github.com" }}
{{- $sent = append $sent "api.github.com authorization" }}
{{- $given = list "GH_TOKEN" }}
{{- end }}
{{- else }}
{{- range $key, $_ := . }}
{{- if not (has $key (list "for" "secret" "env" "header" "prefix")) }}{{ fail (printf "credentials: %s holds a field other than for, secret, env, header and prefix" $for) }}{{ end }}
{{- end }}
{{- $sent = list (printf "%s %s" (trimPrefix "custom:" $for) (lower (default "authorization" .header))) }}
{{- $given = list .env }}
{{- end }}
{{- range $sent }}
{{- if hasKey $headers . }}{{ fail (printf "credentials: %s and %s set the same header for one host: list one of them" (get $headers .) $for) }}{{ end }}
{{- $_ := set $headers . $for }}
{{- $host := index (splitList " " .) 0 }}
{{- $count := add1 (get $counts $host | default 0) }}
{{- if gt $count 16 }}{{ fail (printf "credentials: %s has more than 16 credentials, the most Substrate takes for one host" $host) }}{{ end }}
{{- $_ := set $counts $host $count }}
{{- end }}
{{- range $given }}
{{- if hasKey $vars . }}{{ fail (printf "credentials: %s and %s give the agent the same variable %s: name another" (get $vars .) $for .) }}{{ end }}
{{- $_ := set $vars . $for }}
{{- end }}
  { for = {{ .for | quote }}, secret = {{ .secret | quote }}
{{- if hasKey . "env" }}, env = {{ .env | quote }}{{ end }}
{{- if hasKey . "header" }}, header = {{ .header | quote }}{{ end }}
{{- if hasKey . "prefix" }}, prefix = {{ .prefix | quote }}{{ end }} },
{{- end }}
]
{{- end -}}

{{/*
The install file the daemon reads at /run/dot-agent-deck/cluster/install.toml
(src/substrate/cluster_deck.rs). Every value was checked against the
chart's schema, which allows no quote or line break in any of them.
*/}}
{{- define "deck.installToml" -}}
control_api = {{ .Values.substrate.controlApi | quote }}
router = {{ .Values.substrate.router | quote }}
atespace = "{{ include "deck.fullname" . }}"
agent_image = {{ .Values.images.agent | quote }}
default_size = { cpu = {{ include "deck.cpu" . | quote }}, memory = {{ .Values.defaultSize.memory | quote }} }
credentials = {{ include "deck.credentials" . }}
{{- end -}}

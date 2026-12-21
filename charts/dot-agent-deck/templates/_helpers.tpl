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
each row and quotes none it refuses; it cannot see that a row is there twice,
so that is refused here, by what the row is for.
*/}}
{{- define "deck.credentials" -}}
{{- $seen := dict -}}
[
{{- range .Values.credentials }}
{{- if hasKey $seen .for }}{{ fail (printf "credentials: %s is listed twice: give it one Secret" .for) }}{{ end }}
{{- $_ := set $seen .for true }}
  { for = {{ .for | quote }}, secret = {{ .secret | quote }} },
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

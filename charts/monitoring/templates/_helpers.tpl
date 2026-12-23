{{- define "monitoring.prometheus.name" -}}
{{- printf "%s-prometheus" .Release.Name -}}
{{- end -}}

{{- define "monitoring.prometheus.labels" -}}
app.kubernetes.io/instance: {{ .Release.Name | quote }}
app.kubernetes.io/name: prometheus
app.kubernetes.io/part-of: monitoring
{{- end -}}

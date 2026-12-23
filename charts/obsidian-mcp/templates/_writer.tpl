{{/* The author owns the whole dedicated claim. The planner gets only the
     read-only replica and a separate writable journal subdirectory. */}}
{{- define "obsidian-mcp.writer" -}}
name: {{ .role }}-{{ .index }}
image: {{ .image | quote }}
imagePullPolicy: Never
{{- if eq .role "prepare" }}
command: ["node", "/opt/author.mjs", "init"]
{{- else if eq .role "author" }}
command: ["obsidian-writer-mcp", "worker", "/etc/obsidian-mcp/config.yaml"]
{{- end }}
env:
  - name: VAULT
    value: {{ .vault.name | replace "$" "$$" | quote }}
  {{- if eq .role "author" }}
  - name: VERIFY_URL
    value: "http://{{ .release }}-verification:9092/v1/verify"
  {{- end }}
  - name: HOME
    value: /private
  - name: OBSIDIAN_WRITER_ROLE
    value: author
{{ include "obsidian-mcp.writerSecurity" . }}
volumeMounts:
  - name: config
    mountPath: /etc/obsidian-mcp/config.yaml
    subPath: config.yaml
    readOnly: true
  - name: author-{{ .index }}
    mountPath: /private
  - name: credentials-{{ .index }}
    mountPath: /credentials
    readOnly: true
  - name: author-tmp-{{ .index }}
    mountPath: /tmp
  {{- if eq .role "author" }}
  - name: verification
    mountPath: /run/verify
    readOnly: true
  {{- end }}
{{- end }}

{{- define "obsidian-mcp.writerSecurity" -}}
securityContext:
  runAsUser: 1000
  runAsGroup: 1000
  allowPrivilegeEscalation: false
  readOnlyRootFilesystem: true
  capabilities:
    drop: ["ALL"]
{{- end }}

{{- define "obsidian-mcp.readerName" -}}
{{ ternary "obsidian-reader-mcp" .Release.Name (eq .Release.Name "obsidian-mcp") }}
{{- end }}

{{- define "obsidian-mcp.writerName" -}}
{{ ternary "obsidian-writer-mcp" (printf "%s-writer" .Release.Name) (eq .Release.Name "obsidian-mcp") }}
{{- end }}

{{- define "obsidian-mcp.hasWriter" -}}
{{- range .Values.vaults }}{{ if and .writes .writes.enabled }}1{{ end }}{{ end }}
{{- end }}

{{- define "obsidian-mcp.access" -}}
secret:
  secretName: {{ first . }}-writer-access
  defaultMode: 0440
  items:
    - key: {{ last . }}
      path: {{ last . }}
{{- end }}

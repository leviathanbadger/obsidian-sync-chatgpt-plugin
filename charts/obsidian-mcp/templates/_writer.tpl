{{/* The author owns the whole dedicated claim. The planner gets only the
     read-only replica and a separate writable journal subdirectory. */}}
{{- define "obsidian-mcp.writer" -}}
{{- $author := ne .role "planner" -}}
name: {{ .role }}-{{ .index }}
image: {{ .image | quote }}
imagePullPolicy: Never
{{- if eq .role "prepare" }}
command: ["node", "/opt/author.mjs", "init"]
{{- else if eq .role "author" }}
command: ["obsidian-writer-mcp", "worker", "/etc/obsidian-mcp/config.yaml"]
{{- else }}
command: ["node", "-e", "process.on('SIGTERM', () => process.exit(0)); setInterval(() => {}, 60000)"]
{{- end }}
env:
  - name: VAULT
    value: {{ .vault.name | replace "$" "$$" | quote }}
  {{- if not $author }}
  {{- $approval := default dict .vault.writes.approval }}
  {{- if .vault.writes.allowPatches }}
  - name: OBSIDIAN_WRITER_PATCHES
    value: "true"
  {{- end }}
  - name: OBSIDIAN_WRITER_TUNNEL
    value: {{ printf "sha256:%s:%s" (sha256sum .vault.name) (default "manual" $approval.mode) | quote }}
  {{- end }}
  - name: HOME
    value: /private
  - name: OBSIDIAN_WRITER_ROLE
    value: {{ ternary "author" "planner" $author | quote }}
securityContext:
  runAsUser: 1000
  runAsGroup: 1000
  allowPrivilegeEscalation: false
  readOnlyRootFilesystem: true
  capabilities:
    drop: ["ALL"]
volumeMounts:
  - name: config
    mountPath: /etc/obsidian-mcp
    readOnly: true
  {{- if $author }}
  - name: author-{{ .index }}
    mountPath: /private
  - name: credentials-{{ .index }}
    mountPath: /credentials
    readOnly: true
  - name: author-tmp-{{ .index }}
    mountPath: /tmp
  {{- if eq .role "author" }}
  - name: vault-{{ .index }}
    mountPath: /observed
    readOnly: true
  - name: status
    mountPath: /sync-status
    readOnly: true
  {{- end }}
  {{- else }}
  - name: author-{{ .index }}
    mountPath: /private/replica
    subPath: replica
    readOnly: true
  - name: author-{{ .index }}
    mountPath: /private/journal
    subPath: journal
  {{- end }}
{{- end }}

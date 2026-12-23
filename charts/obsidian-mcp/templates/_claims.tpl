{{/* Stable across vault reordering. Never put raw vault names in resource names.
     Include the whole release in the digest even when its readable prefix is truncated. */}}
{{- define "obsidian-mcp.claim" -}}
{{- $release := index . 0 -}}
{{- $vault := index . 1 -}}
{{- $role := index . 2 -}}
{{- $settings := ternary $vault.headless $vault.writes (eq $role "reader") -}}
{{- $id := list $release $vault.name | toJson | sha256sum | trunc 20 -}}
{{- default (printf "%s-%s-%s" ($release | trunc 34 | trimSuffix "-") $role $id) $settings.claimName -}}
{{- end -}}

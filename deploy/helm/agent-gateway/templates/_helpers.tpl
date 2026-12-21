{{- define "gw.name" -}}{{ .Release.Name }}-agent-gateway{{- end -}}
{{- define "gw.labels" -}}
app.kubernetes.io/name: agent-gateway
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end -}}
{{- define "gw.image" -}}
{{- if .Values.image.digest -}}{{ .Values.image.repository }}@{{ .Values.image.digest }}{{- else -}}{{ .Values.image.repository }}:{{ .Values.image.tag }}{{- end -}}
{{- end -}}

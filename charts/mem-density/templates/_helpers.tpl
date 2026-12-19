{{/*
Expand the name of the chart.
*/}}
{{- define "mem-density.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Create a default fully qualified app name.
*/}}
{{- define "mem-density.fullname" -}}
{{- if .Values.fullnameOverride }}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- $name := default .Chart.Name .Values.nameOverride }}
{{- if contains $name .Release.Name }}
{{- .Release.Name | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" }}
{{- end }}
{{- end }}
{{- end }}

{{/*
Create chart name and version as used by the chart label.
*/}}
{{- define "mem-density.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Common labels
*/}}
{{- define "mem-density.labels" -}}
helm.sh/chart: {{ include "mem-density.chart" . }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
app.kubernetes.io/part-of: mem-density
{{- if .Chart.AppVersion }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
{{- end }}
{{- end }}

{{/*
Component selector labels
*/}}
{{- define "mem-density.memdSelectorLabels" -}}
app.kubernetes.io/name: {{ include "mem-density.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/component: memd
{{- end }}

{{- define "mem-density.controllerSelectorLabels" -}}
app.kubernetes.io/name: {{ include "mem-density.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/component: controller
{{- end }}

{{/*
ServiceAccount names
*/}}
{{- define "mem-density.memdServiceAccountName" -}}
{{- if .Values.memd.serviceAccount.create }}
{{- default (printf "%s-memd" (include "mem-density.fullname" .)) .Values.memd.serviceAccount.name }}
{{- else }}
{{- default "default" .Values.memd.serviceAccount.name }}
{{- end }}
{{- end }}

{{- define "mem-density.controllerServiceAccountName" -}}
{{- if .Values.controller.serviceAccount.create }}
{{- default (printf "%s-controller" (include "mem-density.fullname" .)) .Values.controller.serviceAccount.name }}
{{- else }}
{{- default "default" .Values.controller.serviceAccount.name }}
{{- end }}
{{- end }}

{{/*
Container image references
*/}}
{{- define "mem-density.memdImage" -}}
{{- $tag := default .Chart.AppVersion .Values.memd.image.tag }}
{{- printf "%s:%s" .Values.memd.image.repository $tag }}
{{- end }}

{{- define "mem-density.controllerImage" -}}
{{- $tag := default .Chart.AppVersion .Values.controller.image.tag }}
{{- printf "%s:%s" .Values.controller.image.repository $tag }}
{{- end }}

{{/*
Leader election Lease name
*/}}
{{- define "mem-density.leaderLeaseName" -}}
{{- default (printf "%s-controller-leader" (include "mem-density.fullname" .)) .Values.controller.leaderElection.leaseName }}
{{- end }}

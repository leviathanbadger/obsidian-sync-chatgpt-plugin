# Temperature and reasoning benchmark

2,400 of 2,400 captions completed. 2,399 were usable, 1 hit the token limit, and 2,399 were graded by `gpt-5.4-mini`. 80 of 80 configurations have all cases evaluated.

Estimated spend for the current matrix was $6.2529 on captions and $4.0729 on grading. The cumulative ledger including outstanding reservations and earlier requests totals $24.0023. It includes $0.1375 reserved for calls without reported usage. These estimates use API token counts and rates dated 2026-12-19.

Utility is the mean weighted grade out of 100, counting unusable captions as zero. Grade averages only completed reviews. Missing requests and missing grades do not count as zero. Houdini and synthetic columns report utility separately. The 200-image estimate uses observed caption lengths and replaces cached reads with fresh inputs. It excludes evaluation and application retries.

## Sampling conditions

The shortlist was selected on baseline utility, breaking ties by lower estimated fresh cost. The original default settings are the baseline. The control disables reasoning and omits temperature. The explicit temperatures also disable reasoning. Use the control for temperature comparisons. The baseline has a selection advantage.

Excluding baseline rows, the new conditions used $4.4281 for captions and $3.0514 for grading, $7.4795 combined. These amounts exclude compatibility probes and requests with no reported usage.

| Condition | Calls | Utility | SD | Houdini | Synthetic | Output tokens | Of which reasoning | Cut short | Captions | Grades | 200 fresh |
|---|---|---|---|---|---|---|---|---|---|---|---|
| Baseline | 600 | 90.88 | 13.08 | 89.66 | 91.48 | 185.28 | 57.51 | 1 | $1.8248 | $1.0216 | $0.9829 |
| Control | 600 | 90.12 | 14.51 | 86.91 | 91.73 | 120.66 | 0 | 0 | $1.5191 | $1.0197 | $0.8798 |
| T=0.5 | 600 | 89.50 | 15.34 | 86.16 | 91.17 | 119.72 | 0 | 0 | $1.3940 | $1.0148 | $0.8792 |
| T=0.8 | 600 | 90.07 | 14.36 | 89.09 | 90.56 | 121.10 | 0 | 0 | $1.5150 | $1.0168 | $0.8816 |

SD describes score variation across cases and configurations. There was only one sample per cell, so this study cannot estimate repeatability on the same input.

## Paired changes

Positive deltas favor the second condition. The descriptive 95% intervals resample images with all their configurations together. Mean absolute change measures score movement in either direction. Differences can also reflect sampling and grading noise. Cost changes are USD per 200 fresh captions.

| Set | Comparison | Pairs | Delta | Low | High | Wins | Ties | Losses | Mean abs. | Cut short change | Cost change |
|---|---|---|---|---|---|---|---|---|---|---|---|
| All | Baseline to Control | 600 | -0.75 | -2.15 | 0.70 | 155 | 272 | 173 | 9.02 | -1 | -0.1031 |
| All | Control to T=0.5 | 600 | -0.62 | -1.66 | 0.47 | 164 | 250 | 186 | 9.23 | 0 | -0.0006 |
| All | Control to T=0.8 | 600 | -0.05 | -1.77 | 2.02 | 173 | 247 | 180 | 9.32 | 0 | +0.0018 |
| All | T=0.5 to T=0.8 | 600 | 0.57 | -0.95 | 2.32 | 180 | 256 | 164 | 9.01 | 0 | +0.0024 |
| Houdini | Baseline to Control | 200 | -2.75 | -5.88 | -0.09 | 53 | 78 | 69 | 12.31 | 0 | -0.0548 |
| Houdini | Control to T=0.5 | 200 | -0.75 | -2.88 | 1.06 | 62 | 65 | 73 | 13.00 | 0 | -0.0034 |
| Houdini | Control to T=0.8 | 200 | 2.19 | -1.66 | 7.81 | 66 | 73 | 61 | 13.00 | 0 | -0.0041 |
| Houdini | T=0.5 to T=0.8 | 200 | 2.94 | -0.50 | 7.91 | 71 | 78 | 51 | 12.19 | 0 | -0.0007 |
| Synthetic | Baseline to Control | 400 | 0.25 | -1.12 | 1.67 | 102 | 194 | 104 | 7.38 | -1 | -0.1272 |
| Synthetic | Control to T=0.5 | 400 | -0.56 | -1.89 | 0.69 | 102 | 185 | 113 | 7.34 | 0 | +0.0007 |
| Synthetic | Control to T=0.8 | 400 | -1.17 | -2.64 | 0.25 | 107 | 174 | 119 | 7.48 | 0 | +0.0048 |
| Synthetic | T=0.5 to T=0.8 | 400 | -0.61 | -1.95 | 0.53 | 109 | 178 | 113 | 7.42 | 0 | +0.0040 |
| gpt-5.6-sol | Baseline to Control | 150 | 0.33 | -2.29 | 2.62 | 40 | 65 | 45 | 9.08 | 0 | -0.3491 |
| gpt-5.6-sol | Control to T=0.5 | 150 | -3.42 | -6.46 | -0.67 | 31 | 61 | 58 | 10.08 | 0 | -0.0002 |
| gpt-5.6-sol | Control to T=0.8 | 150 | -2.12 | -4.88 | 0.58 | 39 | 59 | 52 | 10.12 | 0 | +0.0074 |
| gpt-5.6-sol | T=0.5 to T=0.8 | 150 | 1.29 | -2.00 | 4.92 | 52 | 57 | 41 | 10.54 | 0 | +0.0076 |
| gpt-6-luna | Baseline to Control | 180 | -2.29 | -4.48 | -0.21 | 48 | 80 | 52 | 10.35 | 0 | -0.0127 |
| gpt-6-luna | Control to T=0.5 | 180 | -0.52 | -3.23 | 2.05 | 48 | 75 | 57 | 9.76 | 0 | -0.0001 |
| gpt-6-luna | Control to T=0.8 | 180 | 0.10 | -2.29 | 2.88 | 56 | 70 | 54 | 10.17 | 0 | +0.0001 |
| gpt-6-luna | T=0.5 to T=0.8 | 180 | 0.62 | -1.35 | 2.47 | 60 | 75 | 45 | 9.17 | 0 | +0.0002 |
| gpt-6.1-terra | Baseline to Control | 270 | -0.32 | -2.22 | 1.81 | 67 | 127 | 76 | 8.10 | -1 | -0.0266 |
| gpt-6.1-terra | Control to T=0.5 | 270 | 0.86 | -0.83 | 2.62 | 85 | 114 | 71 | 8.40 | 0 | -0.0012 |
| gpt-6.1-terra | Control to T=0.8 | 270 | 1.00 | -1.30 | 3.63 | 78 | 118 | 74 | 8.31 | 0 | -0.0001 |
| gpt-6.1-terra | T=0.5 to T=0.8 | 270 | 0.14 | -1.44 | 2.18 | 68 | 124 | 78 | 8.06 | 0 | +0.0011 |

## Cost and quality

The highest observed utility was 96.46 for **gpt-6.1-terra / default / 4096 / none / 0.5** at $0.4476 per 200 fresh images.

The cheapest complete configuration within two points was **gpt-6-luna / evidence / 1024 / default / default** at $0.0710 per 200 fresh images.

The leader's paired difference against **gpt-6-luna / evidence / 1024 / default / default** was +0.42 points (descriptive 95% bootstrap interval -2.50 to +3.33). The interval resamples images. It does not account for selecting the leader on the same data, model randomness or systematic judge bias.

Each row below improves on the utility of every cheaper complete configuration.

| Model | Prompt | Limit | Effort | Temp | Utility | Grade | Houdini | Synthetic | Cut short | Captions | Grades | 200 fresh |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| gpt-6-luna | concise | 1024 | none | 0.5 | 87.92 | 87.92 | 81.88 | 90.94 | 0 | $0.0031 | $0.0492 | $0.0400 |
| gpt-6-luna | default | 4096 | none | 0.5 | 90.21 | 90.21 | 90.00 | 90.31 | 0 | $0.0038 | $0.0506 | $0.0458 |
| gpt-6-luna | default | 1024 | none | default | 91.67 | 91.67 | 88.12 | 93.44 | 0 | $0.0031 | $0.0506 | $0.0461 |
| gpt-6-luna | evidence | 4096 | none | 0.8 | 92.92 | 92.92 | 94.38 | 92.19 | 0 | $0.0046 | $0.0524 | $0.0543 |
| gpt-6-luna | evidence | 4096 | none | default | 93.12 | 93.12 | 89.38 | 95.00 | 0 | $0.0045 | $0.0525 | $0.0544 |
| gpt-6-luna | evidence | 1024 | default | default | 96.04 | 96.04 | 98.12 | 95.00 | 0 | $0.0074 | $0.0529 | $0.0710 |
| gpt-6.1-terra | default | 4096 | none | 0.5 | 96.46 | 96.46 | 95.00 | 97.19 | 0 | $0.0277 | $0.0502 | $0.4476 |

### Best complete configuration for each model

| Model | Prompt | Limit | Effort | Temp | Utility | Grade | Houdini | Synthetic | Cut short | Captions | Grades | 200 fresh |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| gpt-5.6-sol | evidence | 1024 | none | default | 94.38 | 94.38 | 95.00 | 94.06 | 0 | $0.4516 | $0.0567 | $3.8638 |
| gpt-6-luna | evidence | 1024 | default | default | 96.04 | 96.04 | 98.12 | 95.00 | 0 | $0.0074 | $0.0529 | $0.0710 |
| gpt-6.1-terra | default | 4096 | none | 0.5 | 96.46 | 96.46 | 95.00 | 97.19 | 0 | $0.0277 | $0.0502 | $0.4476 |

### Shortlists by image set

Each set has a highest-utility row and the cheapest choice within two points. Costs here reflect the images in that set alone. Ties favor lower fresh cost.

| Set | Pick | Model | Prompt | Limit | Effort | Temp | Utility | Cut short | 200 fresh |
|---|---|---|---|---|---|---|---|---|---|
| All | Leader | gpt-6.1-terra | default | 4096 | none | 0.5 | 96.46 | 0 | $0.4476 |
| All | Value | gpt-6-luna | evidence | 1024 | default | default | 96.04 | 0 | $0.0710 |
| Houdini | Leader | gpt-6-luna | evidence | 1024 | default | default | 98.12 | 0 | $0.0952 |
| Houdini | Value | gpt-6-luna | evidence | 1024 | default | default | 98.12 | 0 | $0.0952 |
| Synthetic | Leader | gpt-6.1-terra | default | 4096 | none | 0.5 | 97.19 | 0 | $0.3135 |
| Synthetic | Value | gpt-6.1-terra | default | 4096 | none | 0.5 | 97.19 | 0 | $0.3135 |

## Model averages

| Model | Calls | Graded | Utility | Grade | Houdini | Synthetic | Cut short | Captions | Grades | 200 fresh |
|---|---|---|---|---|---|---|---|---|---|---|
| gpt-5.6-sol | 600 | 600 | 88.91 | 88.91 | 88.00 | 89.36 | 0 | $4.9511 | $1.0259 | $2.7253 |
| gpt-6-luna | 720 | 720 | 89.77 | 89.77 | 86.02 | 91.65 | 0 | $0.1094 | $1.2291 | $0.0517 |
| gpt-6.1-terra | 1080 | 1079 | 91.08 | 91.16 | 89.22 | 92.01 | 1 | $1.1923 | $1.8179 | $0.4645 |

## Prompt averages

| Prompt | Calls | Graded | Utility | Grade | Houdini | Synthetic | Cut short | Captions | Grades | 200 fresh |
|---|---|---|---|---|---|---|---|---|---|---|
| concise | 600 | 600 | 89.31 | 89.31 | 88.06 | 89.94 | 0 | $1.2699 | $0.9748 | $1.0000 |
| default | 720 | 720 | 90.62 | 90.62 | 87.68 | 92.10 | 0 | $1.4226 | $1.2158 | $0.6921 |
| evidence | 600 | 600 | 91.52 | 91.52 | 89.12 | 92.72 | 0 | $2.2005 | $1.0626 | $1.0492 |
| keywords | 480 | 479 | 88.74 | 88.92 | 86.76 | 89.73 | 1 | $1.3599 | $0.8197 | $0.9296 |

## Token limit averages

| Token limit | Calls | Graded | Utility | Grade | Houdini | Synthetic | Cut short | Captions | Grades | 200 fresh |
|---|---|---|---|---|---|---|---|---|---|---|
| 256 | 360 | 359 | 90.26 | 90.51 | 90.89 | 89.95 | 1 | $0.7998 | $0.5991 | $1.0024 |
| 1024 | 1200 | 1200 | 89.82 | 89.82 | 87.06 | 91.20 | 0 | $4.8527 | $2.0457 | $1.3092 |
| 4096 | 840 | 840 | 90.56 | 90.56 | 87.97 | 91.85 | 0 | $0.6005 | $1.4282 | $0.2883 |

## Image style averages

| Image style | Calls | Graded | Utility | Grade | Houdini | Synthetic | Cut short | Captions | Grades | 200 fresh |
|---|---|---|---|---|---|---|---|---|---|---|
| diagram | 240 | 240 | 99.56 | 99.56 | — | 99.56 | 0 | $0.6738 | $0.2311 | $0.5615 |
| game | 240 | 240 | 86.88 | 86.88 | — | 86.88 | 0 | $0.6645 | $0.3042 | $0.6804 |
| generated | 320 | 320 | 89.02 | 89.02 | — | 89.02 | 0 | $0.8914 | $0.4391 | $0.7514 |
| houdini | 800 | 800 | 87.95 | 87.95 | 87.95 | — | 0 | $2.3417 | $2.0209 | $1.3531 |
| photo | 800 | 799 | 90.94 | 91.05 | — | 90.94 | 1 | $1.6815 | $1.0776 | $0.6914 |

## All configurations

| Model | Prompt | Limit | Effort | Temp | Calls | Graded | Utility | Grade | Houdini | Synthetic | Cut short | Captions | Grades | 200 fresh |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| gpt-5.6-sol | concise | 256 | default | default | 30 | 30 | 88.33 | 88.33 | 93.12 | 85.94 | 0 | $0.1316 | $0.0490 | $2.1356 |
| gpt-5.6-sol | concise | 256 | none | 0.5 | 30 | 30 | 86.25 | 86.25 | 81.88 | 88.44 | 0 | $0.1597 | $0.0491 | $2.0482 |
| gpt-5.6-sol | concise | 256 | none | 0.8 | 30 | 30 | 89.79 | 89.79 | 94.38 | 87.50 | 0 | $0.0894 | $0.0473 | $2.0418 |
| gpt-5.6-sol | concise | 256 | none | default | 30 | 30 | 88.33 | 88.33 | 85.62 | 89.69 | 0 | $0.1459 | $0.0492 | $2.0400 |
| gpt-5.6-sol | concise | 1024 | default | default | 30 | 30 | 90.21 | 90.21 | 92.50 | 89.06 | 0 | $0.1623 | $0.0493 | $2.1748 |
| gpt-5.6-sol | concise | 1024 | none | 0.5 | 30 | 30 | 87.92 | 87.92 | 85.62 | 89.06 | 0 | $0.1155 | $0.0445 | $2.0396 |
| gpt-5.6-sol | concise | 1024 | none | 0.8 | 30 | 30 | 88.54 | 88.54 | 90.62 | 87.50 | 0 | $0.1252 | $0.0475 | $2.0388 |
| gpt-5.6-sol | concise | 1024 | none | default | 30 | 30 | 89.79 | 89.79 | 89.38 | 90.00 | 0 | $0.1187 | $0.0493 | $2.0492 |
| gpt-5.6-sol | default | 1024 | default | default | 30 | 30 | 91.88 | 91.88 | 88.75 | 93.44 | 0 | $0.2728 | $0.0517 | $2.8519 |
| gpt-5.6-sol | default | 1024 | none | 0.5 | 30 | 30 | 84.79 | 84.79 | 72.50 | 90.94 | 0 | $0.1903 | $0.0515 | $2.6191 |
| gpt-5.6-sol | default | 1024 | none | 0.8 | 30 | 30 | 86.46 | 86.46 | 89.38 | 85.00 | 0 | $0.3038 | $0.0515 | $2.6271 |
| gpt-5.6-sol | default | 1024 | none | default | 30 | 30 | 91.46 | 91.46 | 86.88 | 93.75 | 0 | $0.2526 | $0.0515 | $2.6261 |
| gpt-5.6-sol | evidence | 1024 | default | default | 30 | 30 | 90.00 | 90.00 | 81.88 | 94.06 | 0 | $0.5243 | $0.0578 | $4.7642 |
| gpt-5.6-sol | evidence | 1024 | none | 0.5 | 30 | 30 | 87.92 | 87.92 | 90.00 | 86.88 | 0 | $0.4398 | $0.0568 | $3.8666 |
| gpt-5.6-sol | evidence | 1024 | none | 0.8 | 30 | 30 | 91.25 | 91.25 | 94.38 | 89.69 | 0 | $0.4148 | $0.0570 | $3.9028 |
| gpt-5.6-sol | evidence | 1024 | none | default | 30 | 30 | 94.38 | 94.38 | 95.00 | 94.06 | 0 | $0.4516 | $0.0567 | $3.8638 |
| gpt-5.6-sol | keywords | 1024 | default | default | 30 | 30 | 89.79 | 89.79 | 94.38 | 87.50 | 0 | $0.3166 | $0.0515 | $3.0003 |
| gpt-5.6-sol | keywords | 1024 | none | 0.5 | 30 | 30 | 87.92 | 87.92 | 86.25 | 88.75 | 0 | $0.2041 | $0.0514 | $2.6069 |
| gpt-5.6-sol | keywords | 1024 | none | 0.8 | 30 | 30 | 85.21 | 85.21 | 78.75 | 88.44 | 0 | $0.2879 | $0.0516 | $2.6079 |
| gpt-5.6-sol | keywords | 1024 | none | default | 30 | 30 | 87.92 | 87.92 | 88.75 | 87.50 | 0 | $0.2442 | $0.0518 | $2.6023 |
| gpt-6-luna | concise | 1024 | default | default | 30 | 30 | 90.00 | 90.00 | 85.62 | 92.19 | 0 | $0.0042 | $0.0492 | $0.0486 |
| gpt-6-luna | concise | 1024 | none | 0.5 | 30 | 30 | 87.92 | 87.92 | 81.88 | 90.94 | 0 | $0.0031 | $0.0492 | $0.0400 |
| gpt-6-luna | concise | 1024 | none | 0.8 | 30 | 30 | 87.92 | 87.92 | 85.62 | 89.06 | 0 | $0.0035 | $0.0493 | $0.0401 |
| gpt-6-luna | concise | 1024 | none | default | 30 | 30 | 86.25 | 86.25 | 78.12 | 90.31 | 0 | $0.0028 | $0.0490 | $0.0401 |
| gpt-6-luna | default | 1024 | default | default | 30 | 30 | 90.00 | 90.00 | 85.00 | 92.50 | 0 | $0.0057 | $0.0508 | $0.0584 |
| gpt-6-luna | default | 1024 | none | 0.5 | 30 | 30 | 86.04 | 86.04 | 80.00 | 89.06 | 0 | $0.0029 | $0.0505 | $0.0460 |
| gpt-6-luna | default | 1024 | none | 0.8 | 30 | 30 | 89.58 | 89.58 | 83.75 | 92.50 | 0 | $0.0029 | $0.0505 | $0.0460 |
| gpt-6-luna | default | 1024 | none | default | 30 | 30 | 91.67 | 91.67 | 88.12 | 93.44 | 0 | $0.0031 | $0.0506 | $0.0461 |
| gpt-6-luna | default | 4096 | default | default | 30 | 30 | 91.88 | 91.88 | 90.62 | 92.50 | 0 | $0.0063 | $0.0507 | $0.0555 |
| gpt-6-luna | default | 4096 | none | 0.5 | 30 | 30 | 90.21 | 90.21 | 90.00 | 90.31 | 0 | $0.0038 | $0.0506 | $0.0458 |
| gpt-6-luna | default | 4096 | none | 0.8 | 30 | 30 | 91.67 | 91.67 | 91.25 | 91.88 | 0 | $0.0037 | $0.0504 | $0.0461 |
| gpt-6-luna | default | 4096 | none | default | 30 | 30 | 85.83 | 85.83 | 76.88 | 90.31 | 0 | $0.0034 | $0.0506 | $0.0460 |
| gpt-6-luna | evidence | 1024 | default | default | 30 | 30 | 96.04 | 96.04 | 98.12 | 95.00 | 0 | $0.0074 | $0.0529 | $0.0710 |
| gpt-6-luna | evidence | 1024 | none | 0.5 | 30 | 30 | 93.12 | 93.12 | 92.50 | 93.44 | 0 | $0.0039 | $0.0527 | $0.0546 |
| gpt-6-luna | evidence | 1024 | none | 0.8 | 30 | 30 | 89.58 | 89.58 | 83.12 | 92.81 | 0 | $0.0050 | $0.0526 | $0.0555 |
| gpt-6-luna | evidence | 1024 | none | default | 30 | 30 | 90.21 | 90.21 | 81.88 | 94.38 | 0 | $0.0047 | $0.0525 | $0.0548 |
| gpt-6-luna | evidence | 4096 | default | default | 30 | 30 | 93.54 | 93.54 | 94.38 | 93.12 | 0 | $0.0088 | $0.0532 | $0.0725 |
| gpt-6-luna | evidence | 4096 | none | 0.5 | 30 | 30 | 87.71 | 87.71 | 82.50 | 90.31 | 0 | $0.0046 | $0.0524 | $0.0541 |
| gpt-6-luna | evidence | 4096 | none | 0.8 | 30 | 30 | 92.92 | 92.92 | 94.38 | 92.19 | 0 | $0.0046 | $0.0524 | $0.0543 |
| gpt-6-luna | evidence | 4096 | none | default | 30 | 30 | 93.12 | 93.12 | 89.38 | 95.00 | 0 | $0.0045 | $0.0525 | $0.0544 |
| gpt-6-luna | keywords | 4096 | default | default | 30 | 30 | 88.12 | 88.12 | 78.75 | 92.81 | 0 | $0.0072 | $0.0517 | $0.0615 |
| gpt-6-luna | keywords | 4096 | none | 0.5 | 30 | 30 | 87.71 | 87.71 | 85.62 | 88.75 | 0 | $0.0040 | $0.0516 | $0.0499 |
| gpt-6-luna | keywords | 4096 | none | 0.8 | 30 | 30 | 84.79 | 84.79 | 77.50 | 88.44 | 0 | $0.0044 | $0.0517 | $0.0497 |
| gpt-6-luna | keywords | 4096 | none | default | 30 | 30 | 88.75 | 88.75 | 89.38 | 88.44 | 0 | $0.0053 | $0.0515 | $0.0498 |
| gpt-6.1-terra | concise | 1024 | default | default | 30 | 30 | 88.96 | 88.96 | 87.50 | 89.69 | 0 | $0.0293 | $0.0490 | $0.4275 |
| gpt-6.1-terra | concise | 1024 | none | 0.5 | 30 | 30 | 87.50 | 87.50 | 83.75 | 89.38 | 0 | $0.0195 | $0.0492 | $0.4016 |
| gpt-6.1-terra | concise | 1024 | none | 0.8 | 30 | 30 | 90.21 | 90.21 | 89.38 | 90.62 | 0 | $0.0240 | $0.0491 | $0.4017 |
| gpt-6.1-terra | concise | 1024 | none | default | 30 | 30 | 91.88 | 91.88 | 95.00 | 90.31 | 0 | $0.0223 | $0.0491 | $0.4030 |
| gpt-6.1-terra | concise | 4096 | default | default | 30 | 30 | 92.08 | 92.08 | 91.88 | 92.19 | 0 | $0.0373 | $0.0494 | $0.4245 |
| gpt-6.1-terra | concise | 4096 | none | 0.5 | 30 | 30 | 91.25 | 91.25 | 88.12 | 92.81 | 0 | $0.0265 | $0.0493 | $0.4023 |
| gpt-6.1-terra | concise | 4096 | none | 0.8 | 30 | 30 | 93.54 | 93.54 | 97.50 | 91.56 | 0 | $0.0225 | $0.0489 | $0.4026 |
| gpt-6.1-terra | concise | 4096 | none | default | 30 | 30 | 89.58 | 89.58 | 83.75 | 92.50 | 0 | $0.0267 | $0.0492 | $0.4007 |
| gpt-6.1-terra | default | 256 | default | default | 30 | 30 | 91.04 | 91.04 | 91.25 | 90.94 | 0 | $0.0453 | $0.0502 | $0.4771 |
| gpt-6.1-terra | default | 256 | none | 0.5 | 30 | 30 | 92.50 | 92.50 | 93.75 | 91.88 | 0 | $0.0256 | $0.0504 | $0.4523 |
| gpt-6.1-terra | default | 256 | none | 0.8 | 30 | 30 | 94.58 | 94.58 | 96.88 | 93.44 | 0 | $0.0284 | $0.0504 | $0.4526 |
| gpt-6.1-terra | default | 256 | none | default | 30 | 30 | 91.25 | 91.25 | 91.88 | 90.94 | 0 | $0.0258 | $0.0505 | $0.4535 |
| gpt-6.1-terra | default | 1024 | default | default | 30 | 30 | 91.04 | 91.04 | 86.88 | 93.12 | 0 | $0.0387 | $0.0505 | $0.4745 |
| gpt-6.1-terra | default | 1024 | none | 0.5 | 30 | 30 | 90.62 | 90.62 | 84.38 | 93.75 | 0 | $0.0257 | $0.0506 | $0.4535 |
| gpt-6.1-terra | default | 1024 | none | 0.8 | 30 | 30 | 93.54 | 93.54 | 91.25 | 94.69 | 0 | $0.0317 | $0.0504 | $0.4531 |
| gpt-6.1-terra | default | 1024 | none | default | 30 | 30 | 88.96 | 88.96 | 80.62 | 93.12 | 0 | $0.0297 | $0.0505 | $0.4534 |
| gpt-6.1-terra | default | 4096 | default | default | 30 | 30 | 89.79 | 89.79 | 90.00 | 89.69 | 0 | $0.0387 | $0.0505 | $0.4704 |
| gpt-6.1-terra | default | 4096 | none | 0.5 | 30 | 30 | 96.46 | 96.46 | 95.00 | 97.19 | 0 | $0.0277 | $0.0502 | $0.4476 |
| gpt-6.1-terra | default | 4096 | none | 0.8 | 30 | 30 | 91.67 | 91.67 | 88.75 | 93.12 | 0 | $0.0284 | $0.0504 | $0.4547 |
| gpt-6.1-terra | default | 4096 | none | default | 30 | 30 | 92.08 | 92.08 | 90.62 | 92.81 | 0 | $0.0258 | $0.0505 | $0.4537 |
| gpt-6.1-terra | evidence | 1024 | default | default | 30 | 30 | 92.08 | 92.08 | 93.12 | 91.56 | 0 | $0.0406 | $0.0518 | $0.5466 |
| gpt-6.1-terra | evidence | 1024 | none | 0.5 | 30 | 30 | 90.00 | 90.00 | 86.88 | 91.56 | 0 | $0.0375 | $0.0516 | $0.5047 |
| gpt-6.1-terra | evidence | 1024 | none | 0.8 | 30 | 30 | 90.83 | 90.83 | 88.75 | 91.88 | 0 | $0.0390 | $0.0519 | $0.5056 |
| gpt-6.1-terra | evidence | 1024 | none | default | 30 | 30 | 93.33 | 93.33 | 86.25 | 96.88 | 0 | $0.0412 | $0.0511 | $0.5020 |
| gpt-6.1-terra | evidence | 4096 | default | default | 30 | 30 | 94.38 | 94.38 | 93.75 | 94.69 | 0 | $0.0605 | $0.0515 | $0.5406 |
| gpt-6.1-terra | evidence | 4096 | none | 0.5 | 30 | 30 | 90.42 | 90.42 | 83.12 | 94.06 | 0 | $0.0313 | $0.0517 | $0.5033 |
| gpt-6.1-terra | evidence | 4096 | none | 0.8 | 30 | 30 | 91.25 | 91.25 | 90.00 | 91.88 | 0 | $0.0345 | $0.0517 | $0.5054 |
| gpt-6.1-terra | evidence | 4096 | none | default | 30 | 30 | 88.33 | 88.33 | 83.12 | 90.94 | 0 | $0.0420 | $0.0517 | $0.5081 |
| gpt-6.1-terra | keywords | 256 | default | default | 30 | 29 | 89.79 | 92.89 | 90.62 | 89.38 | 1 | $0.0490 | $0.0502 | $0.5025 |
| gpt-6.1-terra | keywords | 256 | none | 0.5 | 30 | 30 | 91.46 | 91.46 | 91.25 | 91.56 | 0 | $0.0346 | $0.0508 | $0.4758 |
| gpt-6.1-terra | keywords | 256 | none | 0.8 | 30 | 30 | 89.58 | 89.58 | 89.38 | 89.69 | 0 | $0.0331 | $0.0511 | $0.4740 |
| gpt-6.1-terra | keywords | 256 | none | default | 30 | 30 | 90.21 | 90.21 | 90.62 | 90.00 | 0 | $0.0314 | $0.0509 | $0.4760 |
| gpt-6.1-terra | keywords | 4096 | default | default | 30 | 30 | 88.54 | 88.54 | 85.00 | 90.31 | 0 | $0.0383 | $0.0510 | $0.4996 |
| gpt-6.1-terra | keywords | 4096 | none | 0.5 | 30 | 30 | 92.29 | 92.29 | 88.12 | 94.38 | 0 | $0.0339 | $0.0508 | $0.4716 |
| gpt-6.1-terra | keywords | 4096 | none | 0.8 | 30 | 30 | 88.54 | 88.54 | 86.88 | 89.38 | 0 | $0.0284 | $0.0510 | $0.4730 |
| gpt-6.1-terra | keywords | 4096 | none | default | 30 | 30 | 89.17 | 89.17 | 86.88 | 90.31 | 0 | $0.0376 | $0.0512 | $0.4734 |

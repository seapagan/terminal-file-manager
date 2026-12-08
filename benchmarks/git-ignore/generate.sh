#!/usr/bin/env bash
set -euo pipefail
datasets=$1
mkdir -- "$datasets"

generate() {
    local count=$1 rules=$2 depth=$3
    local fixture="$count-$rules-$depth" root="$datasets/$count-$rules-$depth"
    local folder=$root leaf='' rules_file level i name
    GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null git init --quiet --template= "$root"
    mkdir -p -- "$root/.git/info"
    printf '%s\n' '*.swp' priority.dat >"$root/global-ignore"
    printf '%s\n' repo.tmp '!priority.dat' >"$root/.git/info/exclude"

    for ((level = 0; level <= depth; level++)); do
        mkdir -p -- "$folder"
        rules_file=$folder/.gitignore
        for ((i = level; i < rules; i += depth + 1)); do
            case $((i % 4)) in
                0) printf '*.gen%s\n' "$i" ;;
                1) printf '/cache%s/\n' "$i" ;;
                2) printf '**/artifact-%s-[a-z]*.json\n' "$i" ;;
                3) printf '!keep-%s.swp\n' "$i" ;;
            esac
        done >"$rules_file"
        if ((level == 0)); then
            printf '%s\n' '*.log' '!keep-*.log' '**/build-*/**' 'output/' >>"$rules_file"
        fi
        if ((level == depth)); then
            printf '%s\n' '*.tmp' '!repo.tmp' '/only-here' >>"$rules_file"
            leaf=$folder
        fi
        folder=$folder/d$level
    done

    for ((i = 0; i < count; i++)); do
        case $((i % 10)) in
            0) name=file-$i.log ;;
            1) name=source-$i.rs ;;
            2) name=keep-$i.log ;;
            3) name=view-$i.html ;;
            4) name=save-$i.swp ;;
            5) name=item-$i.tmp ;;
            6) name=artifact-$((i % rules))-abc$i.json ;;
            7) name=bundle-$i.gen$((i % rules)) ;;
            8) name=module-$i.toml ;;
            9) mkdir -- "$leaf/target-$i"; continue ;;
        esac
        : >"$leaf/$name"
    done
    printf '%s,%s,%s,%s/%s\n' "$count" "$rules" "$depth" "$fixture" "${leaf#"$root"/}"
}

generate 256 16 1
generate 4096 128 4
generate 40000 512 8

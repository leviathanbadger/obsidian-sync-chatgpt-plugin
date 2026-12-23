"""Exercise the independent API and the real reader using isolated Helm releases."""
import json
import subprocess

from helm_sidecars import KUBE, deploy
import deploy_media


def install(cleanup, helm, release, values, live=False):
    name = release + "-api"
    values["mediaService"] = {"endpoint": f"http://{name}:8080"}
    values["image"] = deploy.build("reader-fixture", deploy.ROOT)
    image = deploy.build("media-fixture", deploy.ROOT, "--target", "media")

    def configure(action, allow_paid=False):
        config = deploy_media.export(json.dumps(values).encode())
        config.update(image=image, storage="128Mi")
        config["limits"] = dict(images=int(allow_paid), videos=0, metadata=0, moderation=0, classifiers=0)
        subprocess.run([*helm, action, name, deploy_media.CHART, "-f", "-", "--wait", "--timeout=90s"],
                       input=json.dumps(config), text=True, check=True)

    cleanup.callback(subprocess.run, [*KUBE, "delete", "pvc", name + "-data",
                                     "--ignore-not-found", "--timeout=90s"], check=True)
    cleanup.callback(subprocess.run, [*helm, "uninstall", name, "--ignore-not-found", "--wait"], check=True)
    configure("install", live)
    return configure

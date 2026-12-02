(ns sample.wrapper
  "Load a documented dependency."
  (:require sample.source-lib))

(defn transform [x]
  (sample.source-lib/another (sample.source-lib/step x)))

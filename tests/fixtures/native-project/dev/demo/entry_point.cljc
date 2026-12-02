(ns demo.entry-point
  (:require [demo.dev :as dev]))

(prn [:load *file* *command-line-args*])

(defn -main [label option]
  (prn [:main (dev/score #?(:clj 4 :default 40))
        label option *command-line-args* *file*])
  23)

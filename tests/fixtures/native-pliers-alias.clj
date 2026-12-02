(ns demo.published-pliers-alias
  (:require [dev.chrisodonnell.pliers :as pliers]))

(defn -main [sentence unicode extra option]
  (prn [sentence unicode extra option *command-line-args* *file*])
  (prn (-> 12
           (pliers/then> (fn [x] (+ x 2)))
           (pliers/tee> (fn [x] (prn [:seen x])))
           (* 3)))
  (prn (->> 4
            (pliers/then>> (fn [x] (* 2 x)))
            (pliers/tee>> (fn [x] (prn [:tail x])))
            (- 43)))
  23)
